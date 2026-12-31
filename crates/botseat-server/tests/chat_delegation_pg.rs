//! Exercise chat proposals against PG17 and a recording Hub boundary.
mod common;

use axum::{
    Json, Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use botseat_core::{
    AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind, SpaceType,
};
use botseat_server::ServerConfig;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
const OWNER: &str = "emp-0112";
const ENT: &str = "chat-enterprise";

fn gen_ed25519() -> (Ed25519KeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(&spki)
    );
    (kp, pem)
}

fn signed_enterprise_req(
    method: Method,
    uri: &str,
    kp: &Ed25519KeyPair,
    enterprise_id: &str,
    user_id: &str,
    body: Value,
) -> Request<Body> {
    let ctx = json!({
        "enterpriseId": enterprise_id,
        "memberId": user_id,
        "sessionId": format!("hub-sess-{user_id}"),
        "authVersion": 1,
        "issuedAt": chrono::Utc::now().to_rfc3339(),
        "username": user_id,
    });
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let raw_body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(serde_json::to_vec(&body).unwrap())
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER);
    if !body.is_null() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder.body(raw_body).unwrap()
}

fn internal_req(method: Method, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, "Bearer ctrl-tok-0112")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

async fn start_mock_http(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn new_enterprise_app(enterprise_id: &str, hub_url: String, pem: String) -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Required,
        sandbox_provider: SandboxProviderKind::Docker,
        enterprise_id: Some(enterprise_id.to_owned()),
        enterprise_name: Some("Acme Spec 011.2".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("hub-inst-tok-0112".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.hub_public_key_pem = Some(pem);
    cfg.control_token = Some("ctrl-tok-0112".to_owned());
    cfg.enterprise_owner_user_id = Some("emp-0112".to_owned());
    cfg.instance_id = Some("inst-0112".to_owned());
    TestApp::with_config(cfg, tmp).await
}

struct Chat {
    app: TestApp,
    signer: Ed25519KeyPair,
    writes: Arc<Mutex<Vec<Value>>>,
    bot: Uuid,
    run: Uuid,
    channel: Uuid,
    sent: Uuid,
}

impl Chat {
    async fn start() -> Self {
        let (signer, pem) = gen_ed25519();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let creates = writes.clone();
        let updates = writes.clone();
        let sent = Uuid::new_v4();
        let hub = Router::new()
            .route("/api/v1/collab/directory", get(|uri:axum::http::Uri| async move {
                if uri.query().unwrap_or_default().contains("offset=0&q=") && !uri.query().unwrap_or_default().contains("q=Ana") {
                    return Json(json!({"members":[{"userId":"guest","memberType":"guest"}],"total":4}));
                }
                Json(json!({"members":[
                    {"userId":"peer","displayName":"Ana","memberType":"member","botId":"private","instanceStatus":"working"},
                    {"userId":OWNER,"displayName":"Me"},
                    {"userId":"guest","memberType":"guest"}
                ]}))
            }))
            .route("/api/v1/collab/delegations",post(move |Json(body):Json<Value>| async move {
                creates.lock().unwrap().push(body);
                Json(json!({"delegationId":sent,"status":"pending_acceptance"}))
            }))
            .route("/api/v1/collab/delegations/{id}/{op}",post(move |Json(body):Json<Value>| async move {
                updates.lock().unwrap().push(body);
                Json(json!({"delegationId":Uuid::new_v4()}))
            }));
        let app = new_enterprise_app(ENT, start_mock_http(hub).await, pem).await;
        let (bot, channel, run) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO users (id) VALUES($1) ON CONFLICT DO NOTHING")
            .bind(OWNER)
            .execute(&app.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO bots(id,owner_user_id,name,status,onboarding_status,space_type,enterprise_lifecycle,environment_mode,is_primary) VALUES($1,$2,'Writer','active','ready','enterprise','active','default_shared',true)")
            .bind(bot).bind(OWNER).execute(&app.pool).await.unwrap();
        sqlx::query("INSERT INTO channels(id,kind,name,group_mode,metadata) VALUES($1,'bot_dm','Writer','relay',$2)")
            .bind(channel).bind(json!({"botId":bot,"ownerUserId":OWNER})).execute(&app.pool).await.unwrap();
        sqlx::query("INSERT INTO channel_members(channel_id,bot_id,ordinal) VALUES($1,$2,0)")
            .bind(channel)
            .bind(bot)
            .execute(&app.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO runs(id,bot_id,channel_id,origin,status) VALUES($1,$2,$3,'user','running')")
            .bind(run).bind(bot).bind(channel).execute(&app.pool).await.unwrap();
        Self {
            app,
            signer,
            writes,
            bot,
            channel,
            run,
            sent,
        }
    }

    async fn call(&self, req: Request<Body>, expected: StatusCode) -> Value {
        let response = self.app.send(req).await;
        let status = response.status();
        let payload = response_json(response).await;
        assert_eq!(status, expected, "{payload}");
        payload
    }

    async fn tool(&self, name: &str, args: Value, expected: StatusCode) -> Value {
        self.call(
            internal_req(
                Method::POST,
                "/api/internal/tools/call",
                json!({
                    "toolName":name,"botId":self.bot,"runId":self.run,"runOrigin":"user",
                    "channelId":self.channel,"arguments":args
                }),
            ),
            expected,
        )
        .await["result"]
            .clone()
    }

    async fn draft(&self, proposal: Value) -> String {
        let result = self
            .tool("PrepareEnterpriseDelegation", proposal, StatusCode::OK)
            .await;
        assert_eq!(result["state"], "awaiting_owner_confirmation");
        result["messageId"].as_str().unwrap().to_owned()
    }

    fn decision(&self, id: &str, owner: &str, body: Value) -> Request<Body> {
        signed_enterprise_req(
            Method::POST,
            &format!("/api/enterprise/collab/chat/{id}"),
            &self.signer,
            ENT,
            owner,
            body,
        )
    }

    async fn confirm(&self, id: &str, expected: StatusCode) {
        let result = self
            .call(self.decision(id, OWNER, json!({"confirm":true})), expected)
            .await;
        if expected == StatusCode::OK {
            assert_eq!(result["state"], "confirmed");
        }
    }

    async fn event(&self, task: Uuid, kind: &str, payload: Value) {
        self.call(internal_req(Method::POST,"/api/internal/enterprise/collab/events",
            json!({"events":[{"eventType":kind,"hubEventId":Uuid::new_v4(),"hubDelegationId":task,"payload":payload}]})), StatusCode::OK).await;
    }

    async fn task(&self, title: &str) -> Value {
        let result = self
            .tool(
                "ListEnterpriseDelegations",
                json!({"query":title}),
                StatusCode::OK,
            )
            .await;
        assert_eq!(
            result["delegations"].as_array().unwrap().len(),
            1,
            "{result}"
        );
        result["delegations"][0].clone()
    }
}

fn send() -> Value {
    json!({"action":"send","recipientUserId":"peer","title":"Report","text":"Check the totals"})
}

#[tokio::test]
async fn delegation_chat_owner_only_single_submission_and_review() {
    let chat = Chat::start().await;
    let found = chat
        .tool(
            "FindEnterpriseColleagues",
            json!({"query":"Ana"}),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        found["colleagues"],
        json!([{"userId":"peer","displayName":"Ana","department":null}])
    );
    let mut guest = send();
    guest["recipientUserId"] = json!("guest");
    chat.tool(
        "PrepareEnterpriseDelegation",
        guest,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let first = chat.draft(send()).await;
    let second = chat.draft(send()).await;
    chat.confirm(&first, StatusCode::CONFLICT).await;
    chat.call(
        chat.decision(&second, OWNER, json!({"confirm":false})),
        StatusCode::OK,
    )
    .await;
    chat.confirm(&second, StatusCode::CONFLICT).await;
    let last = chat.draft(send()).await;
    let (_, local_token) =
        botseat_server::auth::session::issue_local_session(&chat.app.pool, OWNER)
            .await
            .unwrap();
    for confirm in [true, false] {
        let mut unsigned = chat.decision(&last, OWNER, json!({"confirm":confirm}));
        let headers = unsigned.headers_mut();
        headers.remove("x-botseat-hub-context");
        headers.remove("x-botseat-hub-signature");
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {local_token}").parse().unwrap(),
        );
        chat.call(unsigned, StatusCode::FORBIDDEN).await;
    }
    let mut old_epoch = chat.decision(&last, OWNER, json!({"confirm":true}));
    old_epoch
        .headers_mut()
        .insert("x-botseat-ownership-epoch", "987".parse().unwrap());
    chat.call(old_epoch, StatusCode::CONFLICT).await;
    let wrong = chat
        .app
        .send(chat.decision(&last, "peer", json!({"confirm":true})))
        .await;
    assert!(wrong.status().is_client_error());
    let modified = chat
        .app
        .send(chat.decision(&last, OWNER, json!({"confirm":true,"text":"edited"})))
        .await;
    assert!(modified.status().is_client_error());
    assert!(chat.writes.lock().unwrap().is_empty());
    let confirm = || {
        chat.app
            .send(chat.decision(&last, OWNER, json!({"confirm":true})))
    };
    let (a, b) = tokio::join!(confirm(), confirm());
    let mut statuses = [a.status(), b.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    {
        let writes = chat.writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0]["instructions"], "Check the totals");
        assert_eq!(writes[0]["riskLevel"], "medium");
        assert_eq!(
            writes[0]["originChain"]["originScopeCeiling"]["allowedResources"],
            json!([])
        );
        assert_eq!(
            writes[0]["originChain"]["originScopeCeiling"]["maxForwardDepth"],
            u32::MAX
        );
        assert_eq!(writes[0]["idempotencyKey"], format!("chat-{last}"));
        assert!(writes[0].get("proposal").is_none());
    }
    chat.event(
        chat.sent,
        "delegation.accepted",
        json!({"acceptanceLockVersion":2}),
    )
    .await;
    chat.event(
        chat.sent,
        "delegation.delivered",
        json!({"acceptanceLockVersion":3,"delivery":{"summaryText":"Checked"}}),
    )
    .await;
    let task = chat.task("Report").await;
    assert_eq!(task["delivery"]["summaryText"], "Checked");
    let review = chat
        .draft(json!({"action":"rework","delegationId":task["delegationId"],"text":"Add receipts"}))
        .await;
    chat.confirm(&review, StatusCode::OK).await;
    assert_eq!(chat.task("Report").await["status"], "rework_requested");
    chat.event(
        chat.sent,
        "delegation.delivered",
        json!({"acceptanceLockVersion":5,"delivery":{"summaryText":"Receipts attached"}}),
    )
    .await;
    let approve = chat
        .draft(json!({"action":"approve","delegationId":task["delegationId"]}))
        .await;
    chat.confirm(&approve, StatusCode::OK).await;
    assert_eq!(chat.task("Report").await["status"], "verified_accepted");
    let writes = chat.writes.lock().unwrap();
    assert_eq!(writes[1]["decision"], "rework");
    assert_eq!(writes[1]["feedback"], "Add receipts");
    assert_eq!(writes[1]["expectedAcceptanceLockVersion"], 3);
    assert_eq!(writes[2]["decision"], "accept");
    assert_eq!(writes[2]["expectedAcceptanceLockVersion"], 5);
}

#[tokio::test]
async fn delegation_chat_claims_only_the_owners_validated_copy() {
    let chat = Chat::start().await;
    let id = chat.draft(send()).await;
    for edits in [
        json!({"text":"   "}),
        json!({"title":""}),
        json!({"text":"Read /Users/alice/secret.txt"}),
        json!({"recipientUserId":"somebody_else"}),
        json!({"action":"approve"}),
        json!({"projectId":Uuid::new_v4()}),
        json!({"scope":{"allowedResources":["more"]}}),
        json!({"resources":["  "]}),
        json!({"resources":["/Users/alice/secret.txt"]}),
        json!({"riskLevel":"unknown"}),
        json!({"maxForwardDepth":0}),
        json!({"maxForwardDepth":11}),
        json!({"maxForwardDepth":-1}),
    ] {
        let req = chat.decision(&id, OWNER, json!({"confirm":true,"edits":edits}));
        assert!(chat.app.send(req).await.status().is_client_error());
    }
    let edited = json!({"confirm":true,"edits":{"title":"Quarterly report","text":"Verify totals.\nInclude costs."}});
    let denied = chat.decision(&id, "peer", edited.clone());
    assert!(chat.app.send(denied).await.status().is_client_error());
    chat.call(
        chat.decision(
            &id,
            OWNER,
            json!({"confirm":false,"edits":{"text":"change"}}),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(chat.writes.lock().unwrap().is_empty());

    chat.call(chat.decision(&id, OWNER, edited.clone()), StatusCode::OK)
        .await;
    chat.confirm(&id, StatusCode::CONFLICT).await;
    let saved: Value =
        sqlx::query_scalar("SELECT metadata->'delegationChat' FROM channel_messages WHERE id=$1")
            .bind(Uuid::parse_str(&id).unwrap())
            .fetch_one(&chat.app.pool)
            .await
            .unwrap();
    assert_eq!(saved["state"], "confirmed");
    assert_eq!(saved["proposal"]["text"], edited["edits"]["text"]);
    assert_eq!(saved["proposal"]["title"], edited["edits"]["title"]);
    let writes = chat.writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0]["recipientUserId"], "peer");
    assert_eq!(writes[0]["title"], edited["edits"]["title"]);
    assert_eq!(writes[0]["instructions"], edited["edits"]["text"]);
    assert_eq!(
        writes[0]["originChain"]["originScopeCeiling"],
        saved["scope"]
    );
}

#[tokio::test]
async fn delegation_chat_send_settings_match_the_confirmed_scope() {
    for (risk, resources) in [("high", json!(["sales", "design"])), ("low", json!([]))] {
        let chat = Chat::start().await;
        let project = Uuid::new_v4();
        let mut proposal = send();
        proposal["projectId"] = json!(project);
        proposal["resources"] = json!(["previous"]);
        let id = chat.draft(proposal).await;
        let edited = json!({"confirm":true,"edits":{
            "riskLevel":risk, "resources":resources, "text":"Revised"
        }});
        chat.call(chat.decision(&id, OWNER, edited), StatusCode::OK)
            .await;
        let saved: Value = sqlx::query_scalar(
            "SELECT metadata->'delegationChat' FROM channel_messages WHERE id=$1",
        )
        .bind(Uuid::parse_str(&id).unwrap())
        .fetch_one(&chat.app.pool)
        .await
        .unwrap();
        let scope =
            json!({"projectId":project,"allowedResources":resources,"maxForwardDepth":u32::MAX});
        assert_eq!(saved["scope"], scope);
        assert_eq!(saved["proposal"]["riskLevel"], risk);
        assert_eq!(saved["proposal"]["resources"], resources);
        assert!(saved["proposal"].get("maxForwardDepth").is_none());
        let writes = chat.writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0]["originChain"]["originScopeCeiling"], scope);
        assert_eq!(writes[0]["riskLevel"], risk);
        assert_eq!(writes[0]["instructions"], "Revised");
        assert_eq!(writes[0]["recipientUserId"], "peer");
    }
}

#[tokio::test]
async fn delegation_new_direct_and_pending_chat_sends_are_unbounded() {
    let chat = Chat::start().await;
    chat.call(
        signed_enterprise_req(
            Method::POST,
            "/api/enterprise/collab/delegations",
            &chat.signer,
            ENT,
            OWNER,
            json!({"recipientUserId":"peer","title":"Direct","instructions":"Check",
            "scopeCeiling":{"allowedResources":[]}}),
        ),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(
        chat.writes.lock().unwrap()[0]["originChain"]["originScopeCeiling"]["maxForwardDepth"],
        u32::MAX
    );

    let chat = Chat::start().await;
    let id = chat.draft(send()).await;
    sqlx::query("UPDATE channel_messages SET metadata=jsonb_set(jsonb_set(metadata,
        '{delegationChat,proposal,maxForwardDepth}', '0'),'{delegationChat,scope,maxForwardDepth}', '0')
        WHERE id=$1")
        .bind(Uuid::parse_str(&id).unwrap()).execute(&chat.app.pool).await.unwrap();
    chat.confirm(&id, StatusCode::OK).await;
    assert_eq!(
        chat.writes.lock().unwrap()[0]["originChain"]["originScopeCeiling"]["maxForwardDepth"],
        u32::MAX
    );
}

#[tokio::test]
async fn delegation_chat_unbounded_forward_preserves_sent_limits_and_cycle_checks() {
    let chat = Chat::start().await;
    for (title, depth, hops, visited, expected) in [
        ("No forwarding", 0, 0, false, StatusCode::BAD_REQUEST),
        ("Limited", 2, 2, false, StatusCode::BAD_REQUEST),
        ("Cycle", u32::MAX, 12, true, StatusCode::BAD_REQUEST),
        ("Unbounded", u32::MAX, 12, false, StatusCode::OK),
    ] {
        let mut users = vec!["alice", OWNER];
        if visited {
            users.push("peer");
        }
        chat.event(Uuid::new_v4(),"delegation.received",json!({
            "senderUserId":"alice","recipientUserId":OWNER,"status":"pending_acceptance",
            "title":title,"instructions":"Review","originChain":{
                "originInitiatorUserId":"alice","originOutcomeRef":"report","hopCount":hops,"visitedUserIds":users,
                "originScopeCeiling":{"allowedResources":[],"maxForwardDepth":depth}
            }
        })).await;
        let id = chat.task(title).await["delegationId"].clone();
        let accept = chat
            .draft(json!({"action":"accept","delegationId":id}))
            .await;
        chat.confirm(&accept, StatusCode::OK).await;
        let result = chat
            .tool(
                "PrepareEnterpriseDelegation",
                json!({"action":"forward","delegationId":id,"recipientUserId":"peer"}),
                expected,
            )
            .await;
        if expected == StatusCode::OK {
            chat.confirm(result["messageId"].as_str().unwrap(), StatusCode::OK)
                .await;
        }
    }
    let writes = chat.writes.lock().unwrap();
    assert_eq!(writes.len(), 5);
    let chain = &writes.last().unwrap()["originChain"];
    assert_eq!(chain["hopCount"], 13);
    assert_eq!(chain["originScopeCeiling"]["maxForwardDepth"], u32::MAX);
}

#[tokio::test]
async fn delegation_chat_notification_accept_progress_deliver() {
    let chat = Chat::start().await;
    let task = Uuid::new_v4();
    chat.event(
        task,
        "delegation.received",
        json!({"senderUserId":"peer","recipientUserId":OWNER,"status":"pending_acceptance",
        "title":"Totals","instructions":"Report back"}),
    )
    .await;
    let notice:Value=sqlx::query_scalar("SELECT metadata->'delegationChat' FROM channel_messages WHERE channel_id=$1 AND metadata#>>'{delegationChat,state}'='notice'")
        .bind(chat.channel).fetch_one(&chat.app.pool).await.unwrap();
    assert_eq!(notice["instructions"], "Report back");
    let id = &notice["delegationId"];
    for (action, text, status) in [
        ("accept", None, "accepted"),
        ("progress", Some("Halfway"), "in_progress"),
        ("deliver", Some("Ready"), "delivered"),
    ] {
        let msg = chat
            .draft(json!({"action":action,"delegationId":id,"text":text}))
            .await;
        if action == "accept" {
            chat.call(
                chat.decision(
                    &msg,
                    OWNER,
                    json!({"confirm":true,"edits":{"text":"unwanted"}}),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await;
            chat.confirm(&msg, StatusCode::OK).await;
        } else {
            chat.call(
                chat.decision(
                    &msg,
                    OWNER,
                    json!({"confirm":true,"edits":{"title":"other"}}),
                ),
                StatusCode::BAD_REQUEST,
            )
            .await;
            chat.call(
                chat.decision(
                    &msg,
                    OWNER,
                    json!({"confirm":true,"edits":{"text":format!("Revised {action}")}}),
                ),
                StatusCode::OK,
            )
            .await;
        }
        assert_eq!(chat.task("Totals").await["status"], status);
    }
    let writes = chat.writes.lock().unwrap();
    assert_eq!(writes.len(), 3);
    assert_eq!(writes[0]["decision"], "accept");
    assert!(writes[0]["executorBotId"].is_null());
    assert_eq!(writes[1]["summaryText"], "Revised progress");
    assert_eq!(writes[2]["summaryText"], "Revised deliver");
}

#[tokio::test]
async fn delegation_chat_rejects_replaced_primary_and_unbound_run() {
    let chat = Chat::start().await;
    let id = chat.draft(send()).await;
    sqlx::query("UPDATE runs SET channel_id=NULL WHERE id=$1")
        .bind(chat.run)
        .execute(&chat.app.pool)
        .await
        .unwrap();
    chat.tool(
        "ListEnterpriseDelegations",
        json!({}),
        StatusCode::FORBIDDEN,
    )
    .await;
    sqlx::query("UPDATE bots SET is_primary=false WHERE id=$1")
        .bind(chat.bot)
        .execute(&chat.app.pool)
        .await
        .unwrap();
    chat.confirm(&id, StatusCode::CONFLICT).await;
    assert!(chat.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn delegation_chat_narrow_and_forward_use_only_the_approved_scope() {
    let chat = Chat::start().await;
    let project = Uuid::new_v4();
    chat.event(Uuid::new_v4(),"delegation.received",json!({
        "senderUserId":"alice","recipientUserId":OWNER,"status":"pending_acceptance",
        "title":"Review","instructions":"Check balances","originChain":{
            "originInitiatorUserId":"alice","originOutcomeRef":"report","hopCount":0,"visitedUserIds":["alice",OWNER],
            "originScopeCeiling":{"projectId":project,"allowedResources":["a","b"],"maxForwardDepth":2}
        }
    })).await;
    let task = chat.task("Review").await;
    let id = &task["delegationId"];
    for invalid in [json!([]), json!(["c"])] {
        chat.tool(
            "PrepareEnterpriseDelegation",
            json!({"action":"narrow_accept","delegationId":id,"resources":invalid}),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    let msg = chat
        .draft(json!({"action":"narrow_accept","delegationId":id,"resources":["a"]}))
        .await;
    chat.confirm(&msg, StatusCode::OK).await;
    let scope = json!({"projectId":project,"allowedResources":["a"],"maxForwardDepth":2});
    assert_eq!(chat.writes.lock().unwrap()[0]["narrowedScope"], scope);
    chat.tool(
        "PrepareEnterpriseDelegation",
        json!({"action":"forward","delegationId":id,"recipientUserId":"peer","resources":["b"]}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let forward = chat
        .draft(json!({"action":"forward","delegationId":id,"recipientUserId":"peer"}))
        .await;
    let card: Value =
        sqlx::query_scalar("SELECT metadata->'delegationChat' FROM channel_messages WHERE id=$1")
            .bind(Uuid::parse_str(&forward).unwrap())
            .fetch_one(&chat.app.pool)
            .await
            .unwrap();
    assert_eq!(card["instructions"], "Check balances");
    assert_eq!(card["scope"], scope);
    let depth_edit = chat.decision(
        &forward,
        OWNER,
        json!({"confirm":true,"edits":{"maxForwardDepth":3}}),
    );
    assert_eq!(
        chat.app.send(depth_edit).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    for edits in [json!({"resources":["b"]}), json!({"riskLevel":"low"})] {
        chat.call(
            chat.decision(&forward, OWNER, json!({"confirm":true,"edits":edits})),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    chat.confirm(&forward, StatusCode::OK).await;
    assert_eq!(
        chat.writes.lock().unwrap()[1]["originChain"]["originScopeCeiling"],
        scope
    );
}

#[tokio::test]
async fn delegation_chat_expiry_rejection_and_cancellation() {
    let chat = Chat::start().await;
    let expired = chat.draft(send()).await;
    sqlx::query("UPDATE channel_messages SET created_at=now()-interval '31 minutes' WHERE id=$1")
        .bind(Uuid::parse_str(&expired).unwrap())
        .execute(&chat.app.pool)
        .await
        .unwrap();
    chat.confirm(&expired, StatusCode::CONFLICT).await;
    assert!(chat.writes.lock().unwrap().is_empty());
    let send_card = chat.draft(send()).await;
    chat.confirm(&send_card, StatusCode::OK).await;
    let record = chat.task("Report").await;
    let cancel = chat
        .draft(json!({"action":"cancel","delegationId":record["delegationId"]}))
        .await;
    chat.confirm(&cancel, StatusCode::OK).await;
    assert_eq!(chat.task("Report").await["status"], "cancelled");
    let task = Uuid::new_v4();
    chat.event(
        task,
        "delegation.received",
        json!({"senderUserId":"peer","recipientUserId":OWNER,
        "title":"Receipts","instructions":"Check receipts","status":"pending_acceptance"}),
    )
    .await;
    let received = chat.task("Receipts").await;
    let reject=chat.draft(json!({"action":"reject","delegationId":received["delegationId"],"text":"Not available"})).await;
    chat.confirm(&reject, StatusCode::OK).await;
    assert_eq!(chat.task("Receipts").await["status"], "rejected");
    let writes = chat.writes.lock().unwrap();
    assert_eq!(writes[1]["decision"], "cancel");
    assert_eq!(writes[2]["decision"], "reject");
    assert_eq!(writes[2]["reason"], "Not available");
}

#[tokio::test]
async fn delegation_chat_stale_acceptance_cannot_override_a_hub_update() {
    let chat = Chat::start().await;
    let task = Uuid::new_v4();
    chat.event(
        task,
        "delegation.received",
        json!({"senderUserId":"peer","recipientUserId":OWNER,
        "title":"Receipts","status":"pending_acceptance"}),
    )
    .await;
    let received = chat.task("Receipts").await;
    let acceptance = chat
        .draft(json!({"action":"accept","delegationId":received["delegationId"]}))
        .await;
    chat.event(
        task,
        "delegation.cancelled",
        json!({"acceptanceLockVersion":2}),
    )
    .await;
    chat.confirm(&acceptance, StatusCode::CONFLICT).await;
    assert!(chat.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn delegation_chat_picker_preserves_the_employee_selected_for_this_turn() {
    let chat = Chat::start().await;
    let page = chat
        .call(
            signed_enterprise_req(
                Method::GET,
                "/api/enterprise/collab/directory?forDelegation=true",
                &chat.signer,
                ENT,
                OWNER,
                Value::Null,
            ),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        page["members"],
        json!([{"userId":"peer","displayName":"Ana","department":null,"instanceStatus":"working"}])
    );
    let msg = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channel_messages (id,channel_id,sender_kind,content,metadata)
        VALUES($1,$2,'user','#Ana Check the totals',$3)",
    )
    .bind(msg)
    .bind(chat.channel)
    .bind(json!({"delegationRecipientId":"peer"}))
    .execute(&chat.app.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE runs SET user_message_id=$1 WHERE id=$2")
        .bind(msg)
        .bind(chat.run)
        .execute(&chat.app.pool)
        .await
        .unwrap();
    let mut proposal = send();
    proposal["recipientUserId"] = json!("someone-else");
    chat.tool(
        "PrepareEnterpriseDelegation",
        proposal.clone(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    proposal.as_object_mut().unwrap().remove("recipientUserId");
    let card = chat.draft(proposal).await;
    assert!(chat.writes.lock().unwrap().is_empty());
    chat.confirm(&card, StatusCode::OK).await;
    let sent = chat.writes.lock().unwrap();
    assert_eq!(sent[0]["recipientUserId"], "peer");
    assert_eq!(sent[0]["instructions"], "Check the totals");
    assert!(sent[0].get("delegationRecipientId").is_none());
}
