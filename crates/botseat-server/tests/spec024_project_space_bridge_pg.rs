//! PG17 integration tests for Hub Spec 014 / Outer Spec 024 (Tasks 4.1, 4.2, 4.3):
//! - `ProjectChatBridge` inbound `project.*` events, local `enterprise_channel` with primary-bot-only
//!   membership, mention-only triggering, self-message suppression, Hub message ID dedupe, gap
//!   backfill via `GET /api/v1/projects/{id}/messages?afterSequence=`, card status updates, and
//!   Fail-Closed revoke/archive run cancellation
//! - Primary-bot reply relay headers (`x-hub-internal-token`, `x-botseat-enterprise-id`,
//!   `x-botseat-member-id`, `x-botseat-instance-id`, `x-botseat-bot-id`)
//! - Local desktop endpoints (`GET /api/enterprise/projects`, seat authorization auto-filling primary
//!   bot metadata, `GET/POST /api/enterprise/projects/{id}/messages` with human enterprise session)
//! - Tier 3 enterprise project tools (`ProjectSpaceListSeats`, `ProjectSpaceAssignTask`,
//!   `ProjectSpaceSubmitDeliverable`, `ProjectSpaceReviewDeliverable`) rejecting non-primary bots with
//!   `primary_bot_required`
//! - Primary-bot reporting to Hub `PUT /api/v1/internal/instances/{instanceId}/primary-bot`

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::routing::any;
use axum::{Json, Router};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::Bot;
use botseat_core::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind};
use botseat_db::Spec005BotRepo;
use botseat_hub_protocol::headers::{
    HEADER_BOT_ID, HEADER_ENTERPRISE_ID, HEADER_HUB_INTERNAL_TOKEN, HEADER_INSTANCE_ID,
    HEADER_MEMBER_ID,
};
use botseat_server::ServerConfig;
use chrono::Utc;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::{Value, json};
use sqlx::Row;
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct RecordedHubRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: BTreeMap<String, String>,
    body: Value,
}

struct RelayRaceGate {
    hit_hub: Arc<Notify>,
    allow_resp: Arc<Notify>,
    fixed_hub_msg_id: String,
    fixed_sequence: i64,
}

struct PaginatedHubMessages {
    messages: Vec<Value>,
    history_backfill_limit: usize,
    default_page_limit: usize,
}

#[derive(Default)]
struct MockHubState {
    requests: Mutex<Vec<RecordedHubRequest>>,
    backfill_messages: Mutex<Vec<Value>>,
    /// Optional realistic Hub pagination store (keyed by projectId):
    /// with `afterSequence` returns `sequence > after ORDER BY sequence ASC LIMIT limit`;
    /// without `afterSequence` returns the tail of length `limit.unwrap_or(history_backfill_limit)`.
    paginated_messages: Mutex<BTreeMap<String, PaginatedHubMessages>>,
    seats_response: Mutex<Vec<Value>>,
    participants_response: Mutex<Vec<Value>>,
    project_token_usage: Mutex<Option<Value>>,
    /// Optional deterministic barrier for testing the relay-vs-push race.
    relay_race_gate: Mutex<Option<RelayRaceGate>>,
}

async fn mock_hub_handler(
    AxumState(state): AxumState<Arc<MockHubState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body_bytes: axum::body::Bytes,
) -> (StatusCode, Json<Value>) {
    let mut hdr_map = BTreeMap::new();
    for (k, v) in &headers {
        if let Ok(s) = v.to_str() {
            hdr_map.insert(k.as_str().to_ascii_lowercase(), s.to_owned());
        }
    }
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    state.requests.lock().unwrap().push(RecordedHubRequest {
        method: method.as_str().to_owned(),
        path: path.clone(),
        query: query.clone(),
        headers: hdr_map.clone(),
        body: body.clone(),
    });

    if method == Method::GET && path == "/api/v1/me/workspaces" {
        return (
            StatusCode::OK,
            Json(json!({
                "enterpriseId": "ent-spec024",
                "enterpriseName": "Acme Corp",
                "workspaces": [{
                    "projectId": "proj-1",
                    "enterpriseId": "ent-spec024",
                    "name": "Alpha Project",
                    "description": "Cross-instance group chat",
                    "status": "ACTIVE",
                    "visibilityScope": "PROJECT_MEMBERS",
                    "chatChannelId": "hub-ch-proj-1",
                    "participation": "member",
                    "myRole": "MEMBER",
                    "mySeats": [{
                        "seatId": "seat-alice",
                        "projectId": "proj-1",
                        "instanceId": "inst-alpha",
                        "ownerMemberId": "member-alice",
                        "status": "PENDING_AUTHORIZATION"
                    }],
                    "pendingTaskCount": 1
                }],
                "projects": [{
                    "projectId": "proj-1",
                    "enterpriseId": "ent-spec024",
                    "name": "Alpha Project",
                    "description": "Cross-instance group chat",
                    "status": "ACTIVE",
                    "visibilityScope": "PROJECT_MEMBERS",
                    "chatChannelId": "hub-ch-proj-1",
                    "participation": "member",
                    "myRole": "MEMBER",
                    "mySeats": [{
                        "seatId": "seat-alice",
                        "projectId": "proj-1",
                        "instanceId": "inst-alpha",
                        "ownerMemberId": "member-alice",
                        "status": "PENDING_AUTHORIZATION"
                    }],
                    "pendingTaskCount": 1
                }]
            })),
        );
    }

    if method == Method::GET && path == "/api/v1/me/token-usage/projects" {
        let payload = state
            .project_token_usage
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| {
                json!({
                    "window": "current_month",
                    "projects": []
                })
            });
        return (StatusCode::OK, Json(payload));
    }

    if method == Method::GET && path.ends_with("/seats") {
        let seats = state.seats_response.lock().unwrap().clone();
        let participants = state.participants_response.lock().unwrap().clone();
        return (
            StatusCode::OK,
            Json(json!({
                "projectId": "proj-1",
                "seats": seats,
                "participants": participants,
            })),
        );
    }

    if method == Method::POST && path.ends_with("/authorization") {
        let action = body
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("authorize");
        let status = if action == "revoke" {
            "REVOKED"
        } else {
            "AUTHORIZED"
        };
        return (
            StatusCode::OK,
            Json(json!({
                "seat": {
                    "seatId": "seat-alice",
                    "projectId": "proj-1",
                    "instanceId": "inst-alpha",
                    "ownerMemberId": "member-alice",
                    "primaryBotId": body.get("primaryBotId").cloned().unwrap_or(Value::Null),
                    "ownershipEpoch": body.get("ownershipEpoch").cloned().unwrap_or(Value::Null),
                    "botDisplayName": body.get("botDisplayName").cloned().unwrap_or(Value::Null),
                    "mentionHandle": "Jarvis-Alice",
                    "status": status
                }
            })),
        );
    }

    if method == Method::GET && path.ends_with("/messages") {
        let project_id = path
            .strip_prefix("/api/v1/projects/")
            .and_then(|rest| rest.strip_suffix("/messages"))
            .unwrap_or("proj-1")
            .to_owned();
        if let Some(paged) = state
            .paginated_messages
            .lock()
            .unwrap()
            .get(&project_id)
            .map(|p| {
                (
                    p.messages.clone(),
                    p.history_backfill_limit,
                    p.default_page_limit,
                )
            })
        {
            let (all_msgs, tail_limit, page_limit) = paged;
            let mut after_seq: Option<i64> = None;
            let mut limit_param: Option<usize> = None;
            if let Some(q) = query.as_deref() {
                for pair in q.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        match k {
                            "afterSequence" => after_seq = v.parse::<i64>().ok(),
                            "limit" => limit_param = v.parse::<usize>().ok(),
                            _ => {}
                        }
                    }
                }
            }
            let latest = all_msgs
                .iter()
                .filter_map(|m| m.get("sequence").and_then(Value::as_i64))
                .max()
                .unwrap_or(0);
            let selected: Vec<Value> = if let Some(after) = after_seq {
                let lim = limit_param.unwrap_or(page_limit);
                all_msgs
                    .into_iter()
                    .filter(|m| m.get("sequence").and_then(Value::as_i64).unwrap_or(0) > after)
                    .take(lim)
                    .collect()
            } else {
                let lim = limit_param.unwrap_or(tail_limit);
                let skip = all_msgs.len().saturating_sub(lim);
                all_msgs.into_iter().skip(skip).collect()
            };
            return (
                StatusCode::OK,
                Json(json!({
                    "projectId": project_id,
                    "channelId": format!("hub-ch-{project_id}"),
                    "afterSequence": after_seq.unwrap_or(0),
                    "latestSequence": latest,
                    "messages": selected
                })),
            );
        }

        let msgs = state.backfill_messages.lock().unwrap().clone();
        let latest = msgs
            .iter()
            .filter_map(|m| m.get("sequence").and_then(Value::as_i64))
            .max()
            .unwrap_or(0);
        return (
            StatusCode::OK,
            Json(json!({
                "projectId": project_id,
                "channelId": format!("hub-ch-{project_id}"),
                "afterSequence": 0,
                "latestSequence": latest,
                "messages": msgs
            })),
        );
    }

    if method == Method::POST && path.ends_with("/messages") {
        let is_primary_bot = hdr_map.contains_key(HEADER_HUB_INTERNAL_TOKEN);
        let sender_kind = if is_primary_bot {
            "PRIMARY_BOT"
        } else {
            "HUMAN"
        };
        let gate = state.relay_race_gate.lock().unwrap().take();
        let (msg_id, seq) = if let Some(g) = gate {
            g.hit_hub.notify_one();
            g.allow_resp.notified().await;
            (g.fixed_hub_msg_id, g.fixed_sequence)
        } else {
            (format!("hub-msg-{}", new_uuid_v7()), 7)
        };
        return (
            StatusCode::CREATED,
            Json(json!({
                "created": true,
                "message": {
                    "messageId": msg_id,
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "sequence": seq,
                    "senderKind": sender_kind,
                    "senderMemberId": "member-alice",
                    "senderSeatId": if is_primary_bot { json!("seat-alice") } else { Value::Null },
                    "senderInstanceId": if is_primary_bot { json!("inst-alpha") } else { Value::Null },
                    "senderBotId": hdr_map.get(HEADER_BOT_ID).cloned(),
                    "senderDisplay": if is_primary_bot { "Jarvis" } else { "Alice" },
                    "messageType": "text",
                    "content": body.get("content").and_then(Value::as_str).unwrap_or(""),
                    "mentions": body.get("mentions").cloned().unwrap_or_else(|| json!([])),
                    "clientRequestId": body.get("clientRequestId").cloned().unwrap_or(Value::Null),
                    "createdAt": Utc::now().to_rfc3339()
                }
            })),
        );
    }

    if method == Method::POST && path.ends_with("/tasks") {
        return (
            StatusCode::CREATED,
            Json(json!({
                "created": true,
                "delegation": { "delegationId": "del-1", "status": "pending_acceptance" },
                "message": { "messageId": "hub-task-msg-1", "messageType": "task_card" }
            })),
        );
    }

    if method == Method::POST && path.ends_with("/deliveries") {
        return (
            StatusCode::CREATED,
            Json(json!({
                "idempotentReplay": false,
                "delegation": { "delegationId": "del-1", "status": "delivered" },
                "delivery": { "deliveryId": "dlv-1", "deliveryVersion": 1 },
                "message": { "messageId": "hub-dlv-msg-1", "messageType": "delivery_card" }
            })),
        );
    }

    if method == Method::POST && path.ends_with("/review") {
        return (
            StatusCode::OK,
            Json(json!({
                "delegation": { "delegationId": "del-1", "status": "verified_accepted" },
                "delivery": { "deliveryId": "dlv-1", "reviewStatus": "accepted" },
                "reworkRequiresReapproval": false
            })),
        );
    }

    if method == Method::PUT && path.ends_with("/primary-bot") {
        return (
            StatusCode::OK,
            Json(json!({
                "instanceId": "inst-alpha",
                "primaryBotId": body.get("primaryBotId").cloned().unwrap_or(Value::Null),
                "resetSeatIds": [],
                "pausedDelegationIds": []
            })),
        );
    }

    if method == Method::POST && path == "/api/v1/internal/handovers/bots/register" {
        return (StatusCode::OK, Json(json!({ "registered": true })));
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": { "code": "not_found", "message": path } })),
    )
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
        enterprise_id: Some("ent-spec024".to_owned()),
        enterprise_name: Some("Acme Corp".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("inst-tok".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.instance_id = Some("inst-alpha".to_owned());
    cfg.enterprise_owner_user_id = Some("member-alice".to_owned());
    cfg.control_token = Some("test-control-token".to_owned());
    let app = TestApp::with_config(cfg, tmp).await;

    // Seed a local session token for member-alice so `/api/enterprise/*` can be exercised directly
    let token = "enterprise-user-session-token-123".to_owned();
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
    let make_bot = |name: &str| Bot {
        id: new_uuid_v7(),
        owner_user_id: "member-alice".to_owned(),
        name: name.to_owned(),
        title: None,
        description: None,
        instructions: "Enterprise test bot".to_owned(),
        voice: None,
        icon: None,
        color: None,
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
    let (primary, _) = repo.create_bot_with_dm(&make_bot("Jarvis")).await.unwrap();
    assert!(primary.is_primary, "first enterprise bot must be primary");
    let (secondary, _) = repo.create_bot_with_dm(&make_bot("Helper")).await.unwrap();
    assert!(
        !secondary.is_primary,
        "second enterprise bot must NOT be primary"
    );
    (primary, secondary)
}

fn internal_post(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", "Bearer test-control-token")
        .body(Body::from(body.to_string()))
        .unwrap()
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

#[tokio::test]
async fn project_chat_bridge_mention_only_self_skip_dedupe_gap_backfill_and_relay_headers() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, _token) = new_enterprise_app_with_hub(hub_url).await;
    let (primary, secondary) = seed_enterprise_bots(&app.pool).await;

    // 1. Inbound `project.seat_changed` (AUTHORIZED) creates local `enterprise_channel` with ONLY primary bot
    let seat_ev = json!({
        "hubEventId": "ev-seat-1",
        "eventType": "project.seat_changed",
        "hubChannelId": "hub-ch-proj-1",
        "payload": {
            "projectId": "proj-1",
            "seatId": "seat-alice",
            "instanceId": "inst-alpha",
            "ownerMemberId": "member-alice",
            "status": "AUTHORIZED",
            "mentionHandle": "Jarvis-Alice",
            "reason": "seat_authorized"
        }
    });
    let resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            seat_ev,
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let channel_id: Uuid = sqlx::query_scalar(
        "SELECT channel_id FROM enterprise_channel_bindings WHERE project_id = 'proj-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let member_bot_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT bot_id FROM channel_members WHERE channel_id = $1")
            .bind(channel_id)
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        member_bot_ids,
        vec![primary.id],
        "project channel must have ONLY the instance primary bot as local member"
    );

    // 2. Inbound message seq 1 WITHOUT mentions -> recorded, ZERO turns triggered
    let resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-msg-1",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "messageId": "hub-msg-1",
                    "sequence": 1,
                    "senderKind": "HUMAN",
                    "senderMemberId": "member-bob",
                    "senderDisplay": "Bob",
                    "messageType": "text",
                    "content": "Status update for everyone.",
                    "mentions": []
                }
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 3. Inbound message seq 2 mentioning a HUMAN member (not seat) -> ZERO turns triggered
    let resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-msg-2",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "messageId": "hub-msg-2",
                    "sequence": 2,
                    "senderKind": "HUMAN",
                    "senderMemberId": "member-bob",
                    "senderDisplay": "Bob",
                    "messageType": "text",
                    "content": "@Alice please review this.",
                    "mentions": [{ "kind": "member", "memberId": "member-alice" }]
                }
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 4. Inbound message seq 3 sent BY OUR OWN SEAT (even mentioning self) -> ZERO turns triggered
    let resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-msg-3",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "messageId": "hub-msg-3",
                    "sequence": 3,
                    "senderKind": "PRIMARY_BOT",
                    "senderMemberId": "member-alice",
                    "senderSeatId": "seat-alice",
                    "senderInstanceId": "inst-alpha",
                    "senderBotId": primary.id.to_string(),
                    "senderDisplay": "Jarvis",
                    "messageType": "text",
                    "content": "Self echo @Jarvis-Alice",
                    "mentions": [{ "kind": "seat", "seatId": "seat-alice" }]
                }
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let wake_count_before_mention: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'enterprise_project_turn'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        wake_count_before_mention, 0,
        "unmentioned, member-only, and self messages must enqueue zero turns"
    );

    // 5. Gap backfill + mention trigger: skip seq 4 & 5, deliver seq 6 mentioning `seat-alice` with `pairRound.final=true`
    *hub_state.backfill_messages.lock().unwrap() = vec![
        json!({
            "messageId": "hub-msg-4",
            "projectId": "proj-1",
            "channelId": "hub-ch-proj-1",
            "sequence": 4,
            "senderKind": "HUMAN",
            "senderMemberId": "member-bob",
            "senderDisplay": "Bob",
            "messageType": "text",
            "content": "Missed message 4",
            "mentions": [],
            "createdAt": Utc::now().to_rfc3339()
        }),
        json!({
            "messageId": "hub-msg-5",
            "projectId": "proj-1",
            "channelId": "hub-ch-proj-1",
            "sequence": 5,
            "senderKind": "PRIMARY_BOT",
            "senderMemberId": "member-bob",
            "senderSeatId": "seat-bob",
            "senderInstanceId": "inst-beta",
            "senderBotId": "bot-bob",
            "senderDisplay": "Friday",
            "messageType": "task_card",
            "content": "Task card 5",
            "mentions": [],
            "cardRef": { "delegationId": "del-card-5" },
            "cardStatus": "pending_acceptance",
            "createdAt": Utc::now().to_rfc3339()
        }),
    ];

    let msg6_payload = json!({
        "projectId": "proj-1",
        "channelId": "hub-ch-proj-1",
        "messageId": "hub-msg-6",
        "sequence": 6,
        "senderKind": "PRIMARY_BOT",
        "senderMemberId": "member-bob",
        "senderSeatId": "seat-bob",
        "senderInstanceId": "inst-beta",
        "senderBotId": "bot-bob",
        "senderDisplay": "Friday",
        "messageType": "text",
        "content": "@Jarvis-Alice let's finalize the API contract.",
        "mentions": [{ "kind": "seat", "seatId": "seat-alice" }],
        "pairRound": { "current": 5, "limit": 5, "final": true }
    });
    let resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-msg-6",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": msg6_payload
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Duplicate delivery with a DIFFERENT hubEventId but SAME hub messageId must dedupe cleanly
    let resp_dup = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-msg-6-retry",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": msg6_payload
            }),
        ))
        .await;
    assert_eq!(resp_dup.status(), StatusCode::OK);

    // Verify backfill HTTP call happened with `afterSequence=3`
    {
        let reqs = hub_state.requests.lock().unwrap();
        assert!(
            reqs.iter().any(|r| {
                r.method == "GET"
                    && r.path == "/api/v1/projects/proj-1/messages"
                    && r.query.as_deref() == Some("afterSequence=3")
            }),
            "bridge must backfill missing messages via GET /api/v1/projects/proj-1/messages?afterSequence=3"
        );
    }

    // Verify all 6 messages exist exactly once and cursor advanced to 6
    let stored_hub_ids: Vec<String> = sqlx::query_scalar(
        "SELECT client_id FROM channel_messages WHERE channel_id = $1 ORDER BY (metadata->>'hubSequence')::bigint ASC",
    )
    .bind(channel_id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        stored_hub_ids,
        vec![
            "hub-msg-1",
            "hub-msg-2",
            "hub-msg-3",
            "hub-msg-4",
            "hub-msg-5",
            "hub-msg-6"
        ]
    );
    let cursor: i64 = sqlx::query_scalar(
        "SELECT last_synced_sequence FROM enterprise_channel_bindings WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(cursor, 6);

    // Verify EXACTLY ONE `enterprise_project_turn` wake job was enqueued with `pairRound.final == true`
    let wake_rows = sqlx::query(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'enterprise_project_turn'",
    )
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(wake_rows.len(), 1);
    let wake_payload: Value = wake_rows[0].try_get("payload").unwrap();
    assert_eq!(wake_payload["botId"], json!(primary.id));
    assert_eq!(wake_payload["projectId"], json!("proj-1"));
    assert_eq!(wake_payload["pairRound"]["final"], json!(true));

    // 6. `project.card_updated` merges status into local task_card message (hub-msg-5)
    let resp_card = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-card-5",
                "eventType": "project.card_updated",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "delegationId": "del-card-5",
                    "status": "verified_accepted",
                    "comment": "Looks great"
                }
            }),
        ))
        .await;
    assert_eq!(resp_card.status(), StatusCode::OK);
    let card_meta: Value = sqlx::query_scalar(
        "SELECT metadata FROM channel_messages WHERE channel_id = $1 AND client_id = 'hub-msg-5'",
    )
    .bind(channel_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(card_meta["cardStatus"], json!("verified_accepted"));

    // 7. Primary-bot reply relay rejects secondary bot and sends exact 5 headers for primary bot
    let sec_relay = app
        .send(internal_post(
            "/api/internal/enterprise/projects/proj-1/relay-reply",
            json!({
                "botId": secondary.id,
                "channelId": channel_id,
                "content": "Unauthorized non-primary reply"
            }),
        ))
        .await;
    assert_eq!(sec_relay.status(), StatusCode::FORBIDDEN);
    let sec_body = response_json(sec_relay).await;
    assert_eq!(sec_body["error"]["code"], json!("primary_bot_required"));

    let prim_relay = app
        .send(internal_post(
            "/api/internal/enterprise/projects/proj-1/relay-reply",
            json!({
                "botId": primary.id,
                "channelId": channel_id,
                "content": "@Friday-Bob Agreed, dispatching task now.",
                "clientRequestId": "run:test-run-7"
            }),
        ))
        .await;
    assert_eq!(prim_relay.status(), StatusCode::OK);
    {
        let reqs = hub_state.requests.lock().unwrap();
        let relay_req = reqs
            .iter()
            .rev()
            .find(|r| r.method == "POST" && r.path == "/api/v1/projects/proj-1/messages")
            .expect("relay POST recorded");
        assert_eq!(
            relay_req
                .headers
                .get(HEADER_HUB_INTERNAL_TOKEN)
                .map(String::as_str),
            Some("inst-tok")
        );
        assert_eq!(
            relay_req
                .headers
                .get(HEADER_ENTERPRISE_ID)
                .map(String::as_str),
            Some("ent-spec024")
        );
        assert_eq!(
            relay_req.headers.get(HEADER_MEMBER_ID).map(String::as_str),
            Some("member-alice")
        );
        assert_eq!(
            relay_req
                .headers
                .get(HEADER_INSTANCE_ID)
                .map(String::as_str),
            Some("inst-alpha")
        );
        assert_eq!(
            relay_req.headers.get(HEADER_BOT_ID).map(String::as_str),
            Some(primary.id.to_string().as_str())
        );
    }

    // 8. Seat revocation blocks subsequent triggers
    let revoke_ev = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-seat-revoke",
                "eventType": "project.seat_changed",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "seatId": "seat-alice",
                    "instanceId": "inst-alpha",
                    "status": "REVOKED"
                }
            }),
        ))
        .await;
    assert_eq!(revoke_ev.status(), StatusCode::OK);
    let post_revoke_mention = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-msg-8",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "messageId": "hub-msg-8",
                    "sequence": 8,
                    "senderKind": "HUMAN",
                    "senderMemberId": "member-bob",
                    "senderDisplay": "Bob",
                    "messageType": "text",
                    "content": "@Jarvis-Alice ping after revoke",
                    "mentions": [{ "kind": "seat", "seatId": "seat-alice" }]
                }
            }),
        ))
        .await;
    assert_eq!(post_revoke_mention.status(), StatusCode::OK);
    let wake_count_after_revoke: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'enterprise_project_turn'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        wake_count_after_revoke, 1,
        "revoked seat must not enqueue any new project turns"
    );

    hub_handle.abort();
}

#[tokio::test]
async fn local_project_endpoints_human_session_forwarding_primary_bot_reporting_and_fail_closed() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, token) = new_enterprise_app_with_hub(hub_url).await;

    // 1. Creating the first enterprise bot via POST /api/bots reports primary bot to Hub
    let create_bot_resp = app
        .send(user_req(
            Method::POST,
            "/api/bots",
            &token,
            Some(json!({ "name": "Jarvis" })),
        ))
        .await;
    assert_eq!(create_bot_resp.status(), StatusCode::CREATED);
    let created_body = response_json(create_bot_resp).await;
    let primary_bot_id = created_body["bot"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        created_body["bot"]
            .get("isPrimary")
            .or_else(|| created_body["bot"].get("is_primary")),
        Some(&json!(true))
    );
    {
        let reqs = hub_state.requests.lock().unwrap();
        let report_req = reqs
            .iter()
            .find(|r| {
                r.method == "PUT" && r.path == "/api/v1/internal/instances/inst-alpha/primary-bot"
            })
            .expect("primary bot creation must report to Hub");
        assert_eq!(report_req.body["primaryBotId"], json!(primary_bot_id));
        assert_eq!(report_req.body["botDisplayName"], json!("Jarvis"));
    }

    // 2. GET /api/enterprise/projects merges localChannelId & unreadCount
    let list_resp = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects",
            &token,
            None,
        ))
        .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = response_json(list_resp).await;
    assert_eq!(list_body["projects"][0]["projectId"], json!("proj-1"));
    assert!(list_body["projects"][0]["localChannelId"].is_string());
    assert_eq!(list_body["projects"][0]["unreadCount"], json!(0));

    // 2b. System notices do not count as unread; a relayed human post does, and opening the
    // project (POST /api/v0/channels/{id}/read with empty cursors) clears it even though the
    // post created no channel notification.
    let local_cid: Uuid = list_body["projects"][0]["localChannelId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let collab_repo = botseat_db::Spec011CollabRepo::new(app.pool.clone());
    collab_repo
        .upsert_project_channel_message(
            local_cid,
            "hub-msg-system-1",
            None,
            "system",
            None,
            "Bob's primary bot joined the project",
            &json!({}),
        )
        .await
        .unwrap();
    let unread_after = |body: &Value| body["projects"][0]["unreadCount"].clone();
    let list_body = response_json(
        app.send(user_req(
            Method::GET,
            "/api/enterprise/projects",
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(
        unread_after(&list_body),
        json!(0),
        "system notices are not unread"
    );
    collab_repo
        .upsert_project_channel_message(
            local_cid,
            "hub-msg-human-1",
            None,
            "user",
            None,
            "Hello from Bob",
            &json!({}),
        )
        .await
        .unwrap();
    let list_body = response_json(
        app.send(user_req(
            Method::GET,
            "/api/enterprise/projects",
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(unread_after(&list_body), json!(1));
    let read_resp = app
        .send(user_req(
            Method::POST,
            &format!("/api/v0/channels/{local_cid}/read"),
            &token,
            Some(json!({ "throughSequence": "", "throughNotificationSequence": "" })),
        ))
        .await;
    assert_eq!(read_resp.status(), StatusCode::OK);
    let list_body = response_json(
        app.send(user_req(
            Method::GET,
            "/api/enterprise/projects",
            &token,
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(
        unread_after(&list_body),
        json!(0),
        "mark-read clears project unread"
    );

    // 3. POST /api/enterprise/projects/{id}/seats/{seatId}/authorization auto-fills primary bot info
    let auth_resp = app
        .send(user_req(
            Method::POST,
            "/api/enterprise/projects/proj-1/seats/seat-alice/authorization",
            &token,
            Some(json!({ "action": "authorize" })),
        ))
        .await;
    assert_eq!(auth_resp.status(), StatusCode::OK);
    let auth_body = response_json(auth_resp).await;
    assert_eq!(auth_body["seat"]["status"], json!("AUTHORIZED"));
    assert_eq!(auth_body["seat"]["primaryBotId"], json!(primary_bot_id));
    assert_eq!(auth_body["seat"]["botDisplayName"], json!("Jarvis"));

    // 4. POST /api/enterprise/projects/{id}/messages forwards user's enterprise session Bearer (NO internal token!)
    let post_resp = app
        .send(user_req(
            Method::POST,
            "/api/enterprise/projects/proj-1/messages",
            &token,
            Some(json!({
                "content": "Hello team @Jarvis-Alice",
                "mentions": [{ "kind": "seat", "seatId": "seat-alice" }]
            })),
        ))
        .await;
    assert_eq!(post_resp.status(), StatusCode::CREATED);
    {
        let reqs = hub_state.requests.lock().unwrap();
        let human_req = reqs
            .iter()
            .rev()
            .find(|r| r.method == "POST" && r.path == "/api/v1/projects/proj-1/messages")
            .expect("human message POST forwarded to Hub");
        assert_eq!(
            human_req.headers.get("authorization").map(String::as_str),
            Some(format!("Bearer {token}").as_str())
        );
        assert!(
            !human_req.headers.contains_key(HEADER_HUB_INTERNAL_TOKEN),
            "human post must authenticate via user session Bearer, NOT internal token"
        );
    }

    // 5. Hub disconnect must fail closed (503 hub_unreachable_fail_closed)
    hub_handle.abort();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let offline_resp = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-1/messages",
            &token,
            None,
        ))
        .await;
    assert_eq!(offline_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let offline_body = response_json(offline_resp).await;
    assert_eq!(
        offline_body["error"]["code"],
        json!("hub_unreachable_fail_closed")
    );
}

#[tokio::test]
async fn tier3_project_tools_enforce_primary_bot_and_forward_headers() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, _token) = new_enterprise_app_with_hub(hub_url).await;
    let (primary, secondary) = seed_enterprise_bots(&app.pool).await;

    *hub_state.seats_response.lock().unwrap() = vec![json!({
        "seatId": "seat-bob",
        "projectId": "proj-1",
        "instanceId": "inst-beta",
        "ownerMemberId": "member-bob",
        "mentionHandle": "Friday-Bob",
        "status": "AUTHORIZED"
    })];

    let tool_calls = [
        ("ProjectSpaceListSeats", json!({ "projectId": "proj-1" })),
        (
            "ProjectSpaceAssignTask",
            json!({
                "projectId": "proj-1",
                "targetHandle": "Friday-Bob",
                "title": "Build API",
                "instructions": "Implement v1 endpoint"
            }),
        ),
        (
            "ProjectSpaceSubmitDeliverable",
            json!({
                "projectId": "proj-1",
                "delegationId": "del-1",
                "summary": "Implemented and tested",
                "evidenceRefs": [{
                    "evidenceId": "ev-1",
                    "title": "CI report",
                    "summary": "All green",
                    "sourceType": "test_report"
                }]
            }),
        ),
        (
            "ProjectSpaceReviewDeliverable",
            json!({
                "projectId": "proj-1",
                "deliveryId": "dlv-1",
                "decision": "accept",
                "comment": "Approved"
            }),
        ),
    ];

    // 1. Secondary (non-primary) enterprise bot MUST be rejected with 403 `primary_bot_required`
    for (tool, args) in &tool_calls {
        let resp = app
            .send(internal_post(
                "/api/internal/tools/call",
                json!({
                    "toolName": tool,
                    "botId": secondary.id,
                    "arguments": args
                }),
            ))
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "non-primary bot must be forbidden from calling {tool}"
        );
        let body = response_json(resp).await;
        assert_eq!(body["error"]["code"], json!("primary_bot_required"));
    }

    // 2. Primary enterprise bot succeeds for all 4 tools and forwards all 5 canonical headers
    for (tool, args) in &tool_calls {
        let resp = app
            .send(internal_post(
                "/api/internal/tools/call",
                json!({
                    "toolName": tool,
                    "botId": primary.id,
                    "arguments": args
                }),
            ))
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "primary bot must succeed calling {tool}"
        );
        let body = response_json(resp).await;
        assert_eq!(body["ok"], json!(true));
    }

    {
        let reqs = hub_state.requests.lock().unwrap();
        let expected_paths = [
            ("GET", "/api/v1/projects/proj-1/seats"),
            ("POST", "/api/v1/projects/proj-1/tasks"),
            ("POST", "/api/v1/projects/proj-1/tasks/del-1/deliveries"),
            ("POST", "/api/v1/projects/proj-1/deliveries/dlv-1/review"),
        ];
        for (method, path) in expected_paths {
            let matched = reqs
                .iter()
                .find(|r| r.method == method && r.path == path)
                .unwrap_or_else(|| panic!("expected Hub request {method} {path}"));
            assert_eq!(
                matched.headers.get(HEADER_BOT_ID).map(String::as_str),
                Some(primary.id.to_string().as_str())
            );
            assert_eq!(
                matched.headers.get(HEADER_INSTANCE_ID).map(String::as_str),
                Some("inst-alpha")
            );
            assert_eq!(
                matched.headers.get(HEADER_MEMBER_ID).map(String::as_str),
                Some("member-alice")
            );
        }
    }

    // 3. Omitting projectId outside a project channel still fails cleanly with `missing_project_id`
    let missing_pid_resp = app
        .send(internal_post(
            "/api/internal/tools/call",
            json!({
                "toolName": "ProjectSpaceListSeats",
                "botId": primary.id,
                "arguments": {}
            }),
        ))
        .await;
    assert_eq!(missing_pid_resp.status(), StatusCode::BAD_REQUEST);
    let missing_pid_body = response_json(missing_pid_resp).await;
    assert_eq!(
        missing_pid_body["error"]["code"],
        json!("missing_project_id")
    );

    hub_handle.abort();
}

#[tokio::test]
async fn primary_bot_relay_race_push_before_http_201_stores_single_local_row() {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, _token) = new_enterprise_app_with_hub(hub_url).await;
    let (primary, _) = seed_enterprise_bots(&app.pool).await;

    // 1. Create local project channel binding via seat_changed event
    let seat_ev = json!({
        "hubEventId": "ev-race-seat-1",
        "eventType": "project.seat_changed",
        "hubChannelId": "hub-ch-proj-1",
        "payload": {
            "projectId": "proj-1",
            "seatId": "seat-alice",
            "instanceId": "inst-alpha",
            "ownerMemberId": "member-alice",
            "status": "AUTHORIZED",
            "mentionHandle": "Jarvis-Alice"
        }
    });
    let resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            seat_ev,
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let channel_id: Uuid = sqlx::query_scalar(
        "SELECT channel_id FROM enterprise_channel_bindings WHERE project_id = 'proj-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();

    // 2. Seed a local primary-bot reply row exactly as `daemon_executor` persists it before relay
    let local_reply_id = new_uuid_v7();
    let run_id = new_uuid_v7();
    let client_req_id = format!("run:{run_id}");
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, source_run_id,
            conversation_source, message_status, client_id, client_id_scope,
            content, metadata, created_at, updated_at
        )
        VALUES (
            $1, $2, 'agent', $3, $4,
            'channel', 'completed', NULL, NULL,
            'Race test reply from Jarvis', '{}'::jsonb, now(), now()
        )
        "#,
    )
    .bind(local_reply_id)
    .bind(channel_id)
    .bind(primary.id)
    .bind(run_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // 3. Arm deterministic race gate so Hub pauses before returning HTTP 201
    let hit_hub = Arc::new(Notify::new());
    let allow_resp = Arc::new(Notify::new());
    *hub_state.relay_race_gate.lock().unwrap() = Some(RelayRaceGate {
        hit_hub: Arc::clone(&hit_hub),
        allow_resp: Arc::clone(&allow_resp),
        fixed_hub_msg_id: "hub-msg-race-1".to_owned(),
        fixed_sequence: 1,
    });

    let relay_req = internal_post(
        "/api/internal/enterprise/projects/proj-1/relay-reply",
        json!({
            "botId": primary.id,
            "channelId": channel_id,
            "localMessageId": local_reply_id,
            "runId": run_id,
            "content": "Race test reply from Jarvis",
            "clientRequestId": client_req_id,
        }),
    );
    let relay_state = app.state.clone();
    let relay_task = tokio::spawn(async move {
        use tower::ServiceExt;
        botseat_server::build_app(relay_state)
            .oneshot(relay_req)
            .await
            .unwrap()
    });

    // Wait until relay-reply has stamped local_reply_id and hit Hub
    hit_hub.notified().await;

    // Verify local row was stamped with pending scope & clientRequestId BEFORE Hub responded
    let pre_push_row =
        sqlx::query("SELECT client_id_scope, client_id FROM channel_messages WHERE id = $1")
            .bind(local_reply_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        pre_push_row
            .try_get::<Option<String>, _>("client_id_scope")
            .unwrap()
            .as_deref(),
        Some("hub_project_relay_pending")
    );
    assert_eq!(
        pre_push_row
            .try_get::<Option<String>, _>("client_id")
            .unwrap()
            .as_deref(),
        Some(client_req_id.as_str())
    );

    // 4. Inbound `project.message_posted` push arrives BEFORE Hub's HTTP 201 returns
    let push_resp = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-race-push-1",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-1",
                "payload": {
                    "projectId": "proj-1",
                    "channelId": "hub-ch-proj-1",
                    "messageId": "hub-msg-race-1",
                    "sequence": 1,
                    "clientRequestId": client_req_id,
                    "senderKind": "PRIMARY_BOT",
                    "senderMemberId": "member-alice",
                    "senderSeatId": "seat-alice",
                    "senderInstanceId": "inst-alpha",
                    "senderBotId": primary.id.to_string(),
                    "senderDisplay": "Jarvis",
                    "messageType": "text",
                    "content": "Race test reply from Jarvis",
                    "mentions": []
                }
            }),
        ))
        .await;
    assert_eq!(push_resp.status(), StatusCode::OK);

    // 5. Release Hub HTTP 201 response to `internal_relay_project_reply`
    allow_resp.notify_one();
    let relay_resp = relay_task.await.unwrap();
    assert_eq!(relay_resp.status(), StatusCode::OK);
    let relay_body = response_json(relay_resp).await;
    assert_eq!(relay_body["relayed"], json!(true));

    // 6. Assert strictly ONE local row exists, with the original `local_reply_id` finalized to `hub-msg-race-1`
    let rows = sqlx::query(
        "SELECT id, client_id_scope, client_id, upstream_item_id, metadata FROM channel_messages WHERE channel_id = $1",
    )
    .bind(channel_id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        rows.len(),
        1,
        "relay-vs-push race must reconcile into strictly one local channel_messages row"
    );
    assert_eq!(rows[0].try_get::<Uuid, _>("id").unwrap(), local_reply_id);
    assert_eq!(
        rows[0]
            .try_get::<Option<String>, _>("client_id_scope")
            .unwrap()
            .as_deref(),
        Some("hub_project_msg")
    );
    assert_eq!(
        rows[0]
            .try_get::<Option<String>, _>("client_id")
            .unwrap()
            .as_deref(),
        Some("hub-msg-race-1")
    );
    assert_eq!(
        rows[0]
            .try_get::<Option<String>, _>("upstream_item_id")
            .unwrap()
            .as_deref(),
        Some("hub-msg-race-1")
    );
    let meta: Value = rows[0].try_get("metadata").unwrap();
    assert_eq!(meta["relayStatus"], json!("relayed"));
    assert_eq!(meta["hubMessageId"], json!("hub-msg-race-1"));

    hub_handle.abort();
}

#[tokio::test]
async fn project_messages_initial_backfill_omits_after_sequence_seats_pass_participants_and_project_usage_proxy()
 {
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, token) = new_enterprise_app_with_hub(hub_url).await;
    let (_primary, _) = seed_enterprise_bots(&app.pool).await;

    // 1. Initial GET /api/enterprise/projects/{id}/messages WITHOUT afterSequence on cursor 0
    //    must call Hub WITHOUT afterSequence so Hub returns latest `history_backfill_limit` messages.
    *hub_state.backfill_messages.lock().unwrap() = vec![
        json!({
            "messageId": "hub-msg-201",
            "projectId": "proj-1",
            "channelId": "hub-ch-proj-1",
            "sequence": 201,
            "senderKind": "HUMAN",
            "senderMemberId": "member-alice",
            "senderDisplay": "Alice",
            "messageType": "text",
            "content": "Latest window message 201",
            "mentions": [],
            "createdAt": Utc::now().to_rfc3339()
        }),
        json!({
            "messageId": "hub-msg-202",
            "projectId": "proj-1",
            "channelId": "hub-ch-proj-1",
            "sequence": 202,
            "senderKind": "HUMAN",
            "senderMemberId": "member-bob",
            "senderDisplay": "Bob",
            "messageType": "text",
            "content": "Latest window message 202",
            "mentions": [],
            "createdAt": Utc::now().to_rfc3339()
        }),
    ];

    let initial_resp = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-1/messages?limit=200",
            &token,
            None,
        ))
        .await;
    assert_eq!(initial_resp.status(), StatusCode::OK);
    let initial_body = response_json(initial_resp).await;
    assert_eq!(initial_body["messages"].as_array().unwrap().len(), 2);
    assert_eq!(initial_body["messages"][0]["sequence"], json!(201));
    assert_eq!(initial_body["messages"][1]["sequence"], json!(202));
    {
        let reqs = hub_state.requests.lock().unwrap();
        let first_msg_req = reqs
            .iter()
            .find(|r| r.method == "GET" && r.path == "/api/v1/projects/proj-1/messages")
            .expect("initial message pull recorded");
        assert_eq!(
            first_msg_req.query.as_deref(),
            Some("limit=200"),
            "initial unsynced pull must NOT pass afterSequence to Hub"
        );
    }

    // 2. Subsequent GET WITHOUT afterSequence on an already-synced binding pulls tail with
    //    afterSequence=202 AND still returns local synced history (never empty!)
    hub_state.backfill_messages.lock().unwrap().clear();
    let reopen_resp = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-1/messages?limit=200",
            &token,
            None,
        ))
        .await;
    assert_eq!(reopen_resp.status(), StatusCode::OK);
    let reopen_body = response_json(reopen_resp).await;
    assert_eq!(reopen_body["messages"].as_array().unwrap().len(), 2);
    assert_eq!(reopen_body["messages"][0]["sequence"], json!(201));
    assert_eq!(reopen_body["messages"][1]["sequence"], json!(202));
    {
        let reqs = hub_state.requests.lock().unwrap();
        let last_msg_req = reqs
            .iter()
            .rev()
            .find(|r| r.method == "GET" && r.path == "/api/v1/projects/proj-1/messages")
            .expect("reopen message pull recorded");
        assert_eq!(
            last_msg_req.query.as_deref(),
            Some("afterSequence=202&limit=200")
        );
    }

    // 3. GET /api/enterprise/projects/{id}/seats passes `participants` through verbatim
    *hub_state.seats_response.lock().unwrap() = vec![json!({
        "seatId": "seat-alice",
        "projectId": "proj-1",
        "instanceId": "inst-alpha",
        "ownerMemberId": "member-alice",
        "mentionHandle": "Jarvis-Alice",
        "status": "AUTHORIZED"
    })];
    *hub_state.participants_response.lock().unwrap() = vec![
        json!({
            "memberId": "member-alice",
            "displayName": "Alice",
            "projectRole": "WORKSPACE_ADMIN"
        }),
        json!({
            "memberId": "member-carol",
            "displayName": "Carol",
            "projectRole": "MEMBER"
        }),
    ];
    let seats_resp = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-1/seats",
            &token,
            None,
        ))
        .await;
    assert_eq!(seats_resp.status(), StatusCode::OK);
    let seats_body = response_json(seats_resp).await;
    assert_eq!(seats_body["participants"].as_array().unwrap().len(), 2);
    assert_eq!(
        seats_body["participants"][0]["projectRole"],
        json!("WORKSPACE_ADMIN")
    );
    assert_eq!(
        seats_body["participants"][1]["memberId"],
        json!("member-carol")
    );

    // 4. GET /api/v0/workspace/token-usage/projects proxies Hub `/api/v1/me/token-usage/projects`
    *hub_state.project_token_usage.lock().unwrap() = Some(json!({
        "window": "current_month",
        "projects": [
            {
                "projectId": "proj-1",
                "projectName": "Alpha Project",
                "inputTokens": 12000,
                "outputTokens": 3400,
                "totalTokens": 15400,
                "providerSecret": "should_be_stripped"
            }
        ]
    }));
    let usage_resp = app
        .send(user_req(
            Method::GET,
            "/api/v0/workspace/token-usage/projects?window=current_month",
            &token,
            None,
        ))
        .await;
    assert_eq!(usage_resp.status(), StatusCode::OK);
    let usage_body = response_json(usage_resp).await;
    assert_eq!(usage_body["status"], json!("ready"));
    assert_eq!(usage_body["window"], json!("current_month"));
    assert_eq!(usage_body["projects"].as_array().unwrap().len(), 1);
    assert_eq!(usage_body["projects"][0]["projectId"], json!("proj-1"));
    assert_eq!(
        usage_body["projects"][0]["projectName"],
        json!("Alpha Project")
    );
    assert_eq!(usage_body["projects"][0]["inputTokens"], json!(12000));
    assert_eq!(usage_body["projects"][0]["outputTokens"], json!(3400));
    assert_eq!(usage_body["projects"][0]["totalTokens"], json!(15400));
    assert!(
        usage_body["projects"][0].get("providerSecret").is_none(),
        "unknown/sensitive fields must be stripped by sanitizer"
    );

    // 5. Personal space MUST reject `/api/v0/workspace/token-usage/projects` with 403
    let personal_app = TestApp::new_personal().await;
    let personal_token = "personal-user-session-token-123";
    let personal_hash = botseat_core::ids::sha256_hex(personal_token.as_bytes());
    sqlx::query(
        r#"
        INSERT INTO users (id, username, display_name, password_hash, password_algo, is_shadow, created_at, updated_at)
        VALUES ('personal-owner', 'owner', 'Owner', 'x', 'scrypt', false, now(), now())
        ON CONFLICT (id) DO NOTHING
        "#,
    )
    .execute(&personal_app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO sessions (id, user_id, token_hash, source, expires_at, created_at)
        VALUES ($1, 'personal-owner', $2, 'local', now() + interval '1 day', now())
        "#,
    )
    .bind(new_uuid_v7().to_string())
    .bind(&personal_hash)
    .execute(&personal_app.pool)
    .await
    .unwrap();
    let personal_resp = personal_app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/workspace/token-usage/projects?window=current_month")
                .header("authorization", format!("Bearer {personal_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(personal_resp.status(), StatusCode::FORBIDDEN);
    let personal_body = response_json(personal_resp).await;
    assert_eq!(
        personal_body["error"]["code"],
        json!("enterprise_collab_disabled")
    );

    hub_handle.abort();
}

#[tokio::test]
async fn push_before_first_open_backfills_tail_without_gap_and_load_earlier_reaches_older_history()
{
    let (hub_url, hub_state, hub_handle) = start_mock_hub().await;
    let (app, token) = new_enterprise_app_with_hub(hub_url).await;
    let (_primary, _) = seed_enterprise_bots(&app.pool).await;

    let make_hub_msg = |project_id: &str, seq: i64| {
        json!({
            "messageId": format!("hub-{project_id}-msg-{seq}"),
            "projectId": project_id,
            "channelId": format!("hub-ch-{project_id}"),
            "sequence": seq,
            "senderKind": "HUMAN",
            "senderMemberId": "member-bob",
            "senderDisplay": "Bob",
            "messageType": "text",
            "content": format!("Project message #{seq}"),
            "mentions": [],
            "createdAt": Utc::now().to_rfc3339()
        })
    };

    // 1. Seed fake Hub with 500 messages (#1..#500) for `proj-tail` (tail limit 100, page limit 200)
    let all_500: Vec<Value> = (1..=500).map(|s| make_hub_msg("proj-tail", s)).collect();
    hub_state.paginated_messages.lock().unwrap().insert(
        "proj-tail".to_owned(),
        PaginatedHubMessages {
            messages: all_500,
            history_backfill_limit: 100,
            default_page_limit: 200,
        },
    );

    // 2. Push of #501 arrives while local cursor is 0 (before first open)
    let push_501 = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-proj-tail-501",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-tail",
                "payload": make_hub_msg("proj-tail", 501)
            }),
        ))
        .await;
    assert_eq!(push_501.status(), StatusCode::OK);

    // Verify initial backfill on cursor 0 omitted `afterSequence` so Hub returned the tail (#401..#500)
    {
        let reqs = hub_state.requests.lock().unwrap();
        let backfill_req = reqs
            .iter()
            .find(|r| r.method == "GET" && r.path == "/api/v1/projects/proj-tail/messages")
            .expect("push-before-first-open backfill request recorded");
        assert!(
            backfill_req
                .query
                .as_deref()
                .is_none_or(|q| !q.contains("afterSequence=")),
            "cursor-0 push backfill must omit afterSequence so Hub returns the tail, got {:?}",
            backfill_req.query
        );
    }

    let cursor_after_push: i64 = sqlx::query_scalar(
        "SELECT last_synced_sequence FROM enterprise_channel_bindings WHERE project_id = 'proj-tail'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(cursor_after_push, 501);

    // 3. First open WITHOUT afterSequence must return a contiguous tail ending at #501 (#401..#501)
    let open_resp = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-tail/messages?limit=200",
            &token,
            None,
        ))
        .await;
    assert_eq!(open_resp.status(), StatusCode::OK);
    let open_body = response_json(open_resp).await;
    let seqs: Vec<i64> = open_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["sequence"].as_i64().unwrap())
        .collect();
    let expected_tail: Vec<i64> = (401..=501).collect();
    assert_eq!(
        seqs, expected_tail,
        "first open after push-before-first-open must return contiguous #401..#501 with no gap"
    );

    // 4. "Load earlier" backwards paging still reaches messages older than the tail (#201..#400, #1..#200)
    let earlier_1 = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-tail/messages?afterSequence=200&limit=200",
            &token,
            None,
        ))
        .await;
    assert_eq!(earlier_1.status(), StatusCode::OK);
    let earlier_1_body = response_json(earlier_1).await;
    let earlier_1_seqs: Vec<i64> = earlier_1_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["sequence"].as_i64().unwrap())
        .collect();
    assert_eq!(earlier_1_seqs, (201..=400).collect::<Vec<i64>>());

    let earlier_2 = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-tail/messages?afterSequence=0&limit=200",
            &token,
            None,
        ))
        .await;
    assert_eq!(earlier_2.status(), StatusCode::OK);
    let earlier_2_body = response_json(earlier_2).await;
    let earlier_2_seqs: Vec<i64> = earlier_2_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["sequence"].as_i64().unwrap())
        .collect();
    assert_eq!(earlier_2_seqs, (1..=200).collect::<Vec<i64>>());

    // 5. Multi-page gap backfill when cursor > 0 (cursor = 1, push #501 arrives -> pages forward to #501)
    let all_500_p2: Vec<Value> = (1..=500).map(|s| make_hub_msg("proj-gap", s)).collect();
    hub_state.paginated_messages.lock().unwrap().insert(
        "proj-gap".to_owned(),
        PaginatedHubMessages {
            messages: all_500_p2,
            history_backfill_limit: 100,
            default_page_limit: 200,
        },
    );
    let push_1 = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-proj-gap-1",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-gap",
                "payload": make_hub_msg("proj-gap", 1)
            }),
        ))
        .await;
    assert_eq!(push_1.status(), StatusCode::OK);

    let push_gap_501 = app
        .send(internal_post(
            "/api/internal/enterprise/collab/events",
            json!({
                "hubEventId": "ev-proj-gap-501",
                "eventType": "project.message_posted",
                "hubChannelId": "hub-ch-proj-gap",
                "payload": make_hub_msg("proj-gap", 501)
            }),
        ))
        .await;
    assert_eq!(push_gap_501.status(), StatusCode::OK);

    let gap_cursor: i64 = sqlx::query_scalar(
        "SELECT last_synced_sequence FROM enterprise_channel_bindings WHERE project_id = 'proj-gap'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(gap_cursor, 501);

    let gap_open = app
        .send(user_req(
            Method::GET,
            "/api/enterprise/projects/proj-gap/messages?limit=200",
            &token,
            None,
        ))
        .await;
    assert_eq!(gap_open.status(), StatusCode::OK);
    let gap_open_body = response_json(gap_open).await;
    let gap_open_seqs: Vec<i64> = gap_open_body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["sequence"].as_i64().unwrap())
        .collect();
    assert_eq!(gap_open_seqs, (302..=501).collect::<Vec<i64>>());

    hub_handle.abort();
}
