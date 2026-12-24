//! Spec 019 task 5.1: data contract for the concise goal detail. Verifies that a proposal
//! awaiting approval stays visible in list summaries and `needs_me` while the previous
//! revision keeps running, that detail exposes the exact proposal for approval, that stale
//! approvals are rejected, and that planning failure / prereview flags no longer require the
//! full planner thread.

mod common;
use botseat_server::outcome::brief::{BriefInference, OutcomeBriefService};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct SavedBrief(AtomicUsize);

#[async_trait::async_trait]
impl BriefInference for SavedBrief {
    async fn infer(&self, owner: &str, bot: Option<Uuid>, _: &str, source: &str) -> Option<String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let snapshot: Value = serde_json::from_str(source).unwrap();
        assert_eq!(owner, "u-019-disclose");
        assert!(bot.is_some());
        assert_eq!(snapshot["goal"][0], "Ship pricing page with Stripe tax");
        assert_eq!(
            snapshot["acceptance"][1]["statement"],
            "Tax is shown at checkout"
        );
        let item =
            json!({"title":"Show tax", "quote":"Stripe tax", "explanation":"Show tax at checkout"});
        Some(json!({"background":item,"intent":item,"risks":[],"prerequisites":[],"proposedTasks":[]}).to_string())
    }
}

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, OutcomeThreadRole, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, User};
use botseat_db::{BotRepo, IdentityRepo, OutcomeRepo, hash_password_argon2id};
use chrono::{Duration, Utc};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use uuid::Uuid;

async fn seed_user_and_token(app: &TestApp, user_id: &str, username: &str) -> String {
    let id_repo = IdentityRepo::new(app.pool.clone());
    let now = Utc::now();
    let hash = hash_password_argon2id("TestPass123!").expect("hash");
    id_repo
        .upsert_user(&User {
            id: user_id.to_owned(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: Some(format!("{username}@example.test")),
            account_source: "local".to_owned(),
            password_hash: Some(hash),
            password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("upsert user");
    let raw_token = format!("tok-{}-{}", user_id, Uuid::new_v4().simple());
    id_repo
        .upsert_session(&botseat_core::models::Session {
            id: format!("sess-{}", Uuid::new_v4().simple()),
            user_id: user_id.to_owned(),
            token_hash: botseat_core::sha256_hex(raw_token.as_bytes()),
            source: botseat_core::enums::SessionSource::Local,
            refreshed_at: Some(now),
            expires_at: now + Duration::hours(24),
            revoked_at: None,
            created_at: now,
        })
        .await
        .expect("insert session");
    raw_token
}

async fn seed_bot(app: &TestApp, owner_user_id: &str, name: &str) -> Uuid {
    let bot_id = new_uuid_v7();
    let now = Utc::now();
    BotRepo::new(app.pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_user_id.to_owned(),
            name: name.to_owned(),
            title: Some(name.to_owned()),
            description: None,
            instructions: "Be helpful".to_owned(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "default_shared".to_owned(),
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
        })
        .await
        .expect("insert bot");
    bot_id
}

fn req(method: Method, uri: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    tok: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let resp = app.send(req(method, uri, tok, body)).await;
    let status = resp.status();
    (status, response_json(resp).await)
}

fn find<'a>(list: &'a Value, id: &str) -> Option<&'a Value> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == id)
}

async fn create_standard(app: &TestApp, tok: &str, bot_id: Uuid, title: &str, key: &str) -> String {
    let (status, body) = call(
        app,
        Method::POST,
        "/api/v0/outcomes",
        tok,
        Some(json!({
            "kind": "standard",
            "title": title,
            "botId": bot_id,
            "autoPlan": false,
            "clientRequestId": format!("req-019-create-{key}")
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn owner_feedback_keeps_the_pending_plan_refreshing_until_revised() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-019-feedback", "feedback019").await;
    let bot = seed_bot(&app, "u-019-feedback", "FeedbackBot").await;
    let oid = create_standard(&app, &tok, bot, "Review draft", "feedback").await;
    let base = format!("/api/v0/outcomes/{oid}");
    let (s, _) = call(
        &app,
        Method::POST,
        &format!("{base}/revisions"),
        &tok,
        Some(json!({
            "contract": {
                "title": "Review draft",
                "goalStatement": "Check the totals",
                "criteria": [{ "ordinal": 1, "statement": "Totals match", "required": true }]
            },
            "clientRequestId": "rev-feedback"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, before) = call(&app, Method::GET, &base, &tok, None).await;
    assert_eq!(before["planningActive"], false);
    let (s, turn) = call(
        &app,
        Method::POST,
        &format!("{base}/thread/messages"),
        &tok,
        Some(json!({ "text": "Include tax", "clientRequestId": "adjust-feedback" })),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{turn}");
    let (_, detail) = call(&app, Method::GET, &base, &tok, None).await;
    let (_, list) = call(&app, Method::GET, "/api/v0/outcomes", &tok, None).await;
    for record in [&detail, find(&list, &oid).unwrap()] {
        assert_eq!(record["planningActive"], true);
        assert_eq!(record["pendingContractRevision"], 1);
    }
}

#[tokio::test]
async fn pending_v2_stays_visible_while_v1_runs_and_stale_approval_is_rejected() {
    let mut app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-019-disclose", "owner019").await;
    let bot_id = seed_bot(&app, "u-019-disclose", "PlanBot").await;
    let oid = create_standard(&app, &tok, bot_id, "Launch pricing page", "main").await;

    // v1: approve, which materializes queued work so the aggregate status becomes `running`.
    let (s, _) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions"),
        &tok,
        Some(json!({
            "contract": {
                "title": "Pricing v1",
                "goalStatement": "Ship pricing page",
                "criteria": [{ "ordinal": 1, "statement": "Page is live", "required": true }]
            },
            "plan": [{ "key": "build", "title": "Build page", "botId": bot_id, "criterionOrdinals": [1] }],
            "clientRequestId": "req-019-rev-1"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, v1) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
        &tok,
        Some(json!({ "expectedRevision": 1, "confirmationText": "ok", "clientRequestId": "req-019-app-1" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v1}");
    assert_eq!(v1["status"], "running");
    assert_eq!(v1["pendingContractRevision"], Value::Null);
    assert_eq!(v1["proposal"], Value::Null);

    // v2 proposal while v1 work keeps running.
    let model = Arc::new(SavedBrief::default());
    app.state.outcome_briefs = Arc::new(OutcomeBriefService::new(model.clone()));
    let (s, _) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions"),
        &tok,
        Some(json!({
            "baseRevision": 1,
            "contract": {
                "title": "Pricing v2",
                "goalStatement": "Ship pricing page with Stripe tax",
                "boundaries": { "included": ["Stripe tax"], "excluded": ["Invoicing"] },
                "criteria": [
                    { "ordinal": 1, "statement": "Page is live", "required": true },
                    { "ordinal": 2, "statement": "Tax is shown at checkout", "required": true }
                ]
            },
            "plan": [
                { "key": "build", "title": "Build page", "botId": bot_id, "criterionOrdinals": [1] },
                { "key": "tax", "title": "Add tax", "botId": bot_id, "dependsOn": ["build"], "criterionOrdinals": [2] }
            ],
            "changeSummary": "Adds Stripe tax; extends scope to checkout",
            "clientRequestId": "req-019-rev-2"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);

    // List summary: aggregate status unchanged, pending proposal visible without detail requests.
    let (s, list) = call(&app, Method::GET, "/api/v0/outcomes?limit=100", &tok, None).await;
    assert_eq!(s, StatusCode::OK);
    let row = find(&list, &oid).expect("listed");
    assert_eq!(row["status"], "running");
    assert_eq!(row["currentContractRevision"], 1);
    assert_eq!(row["pendingContractRevision"], 2);
    assert_eq!(row["planningFailed"], false);

    // Server-side `needs_me` view also includes it.
    let (_, needs) = call(
        &app,
        Method::GET,
        "/api/v0/outcomes?view=needs_me",
        &tok,
        None,
    )
    .await;
    assert!(
        find(&needs, &oid).is_some(),
        "pending v2 must be in needs_me: {needs}"
    );

    // Detail: active revision stays v1, proposal carries v2 with its own criteria and plan.
    let (s, detail) = call(
        &app,
        Method::GET,
        &format!("/api/v0/outcomes/{oid}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(detail["contractRevision"]["revision"], 1);
    assert_eq!(detail["pendingContractRevision"], 2);
    assert_eq!(detail["proposal"]["revision"], 2);
    // The save warms this version before the first read. Reopening uses the durable copy.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let saved = OutcomeRepo::new(app.pool.clone())
                .get_outcome(oid.parse().unwrap())
                .await
                .unwrap()
                .unwrap();
            if saved.brief_cache.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("brief cache warmed after commit");
    let (s, brief) = call(
        &app,
        Method::GET,
        &format!("/api/v0/outcomes/{oid}/brief"),
        &tok,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(brief["revisionId"], detail["proposal"]["id"]);
    assert_eq!(brief["outcomeRevision"], detail["revision"]);
    assert_eq!(brief["contractRevision"], 1);
    assert_eq!(brief["intent"]["title"], "Show tax");
    assert_eq!(model.0.load(Ordering::SeqCst), 1);
    app.state.outcome_briefs = Arc::default();
    assert_eq!(detail["proposal"]["status"], "pending_approval");
    assert_eq!(detail["proposal"]["criteria"].as_array().unwrap().len(), 2);
    assert_eq!(detail["proposal"]["deliverables"]["plan"][1]["key"], "tax");
    assert_eq!(
        detail["proposal"]["deliverables"]["changeSummary"],
        "Adds Stripe tax; extends scope to checkout"
    );
    assert!(detail.get("prereviewTurnId").is_some());
    let expected = detail["revision"].as_i64().unwrap();

    // Re-confirming the already approved v1 is stale now and must not return success.
    let (s, stale) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
        &tok,
        Some(json!({ "expectedRevision": expected, "confirmationText": "ok", "clientRequestId": "req-019-app-stale" })),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{stale}");
    assert_eq!(stale["error"]["code"], "superseded_revision");

    // Approving the proposal itself succeeds and clears the pending marker.
    let (s, v2) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions/2/approve"),
        &tok,
        Some(json!({ "expectedRevision": expected, "confirmationText": "ok", "clientRequestId": "req-019-app-2" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v2}");
    assert_eq!(v2["currentContractRevision"], 2);
    assert_eq!(v2["pendingContractRevision"], Value::Null);
    let (_, list) = call(&app, Method::GET, "/api/v0/outcomes?limit=100", &tok, None).await;
    assert_eq!(
        find(&list, &oid).unwrap()["pendingContractRevision"],
        Value::Null
    );
    let (_, needs) = call(
        &app,
        Method::GET,
        "/api/v0/outcomes?view=needs_me",
        &tok,
        None,
    )
    .await;
    assert!(find(&needs, &oid).is_none());
}

#[tokio::test]
async fn planning_failure_and_prereview_flags_come_from_list_and_detail() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-019-flags", "flags019").await;
    let bot_id = seed_bot(&app, "u-019-flags", "FlagBot").await;
    let oid = create_standard(&app, &tok, bot_id, "Plan that fails", "flags").await;
    let id = Uuid::parse_str(&oid).unwrap();

    let mut tx = app.pool.begin().await.unwrap();
    let planner = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        id,
        OutcomeThreadRole::Planner,
        Some(bot_id),
    )
    .await
    .unwrap();
    OutcomeRepo::append_turn_in_tx(
        &mut tx,
        planner.id,
        None,
        None,
        "contract_plan",
        "failed",
        &json!({}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE outcomes SET status = 'draft' WHERE id = $1")
        .bind(id)
        .execute(&app.pool)
        .await
        .unwrap();

    let (_, list) = call(&app, Method::GET, "/api/v0/outcomes?limit=100", &tok, None).await;
    let row = find(&list, &oid).unwrap();
    assert_eq!(row["planningFailed"], true);
    assert_eq!(row["pendingContractRevision"], Value::Null);
    let (_, detail) = call(
        &app,
        Method::GET,
        &format!("/api/v0/outcomes/{oid}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(detail["planningFailed"], true);
    assert_eq!(detail["prereviewTurnId"], Value::Null);

    // A reviewer prereview bound to the active revision is surfaced by id.
    let (s, _) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions"),
        &tok,
        Some(json!({
            "contract": {
                "title": "Flags",
                "goalStatement": "Recover the plan",
                "criteria": [{ "ordinal": 1, "statement": "Done", "required": true }]
            },
            "clientRequestId": "req-019-flags-rev-1"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, approved) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
        &tok,
        Some(json!({ "expectedRevision": detail["revision"], "confirmationText": "ok", "clientRequestId": "req-019-flags-app-1" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{approved}");
    assert_eq!(approved["planningFailed"], false);
    let rev_id = approved["contractRevision"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut tx = app.pool.begin().await.unwrap();
    let reviewer = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        id,
        OutcomeThreadRole::Reviewer,
        Some(bot_id),
    )
    .await
    .unwrap();
    OutcomeRepo::append_turn_in_tx(
        &mut tx,
        reviewer.id,
        None,
        None,
        "review",
        "completed",
        &json!({ "contractRevisionId": "00000000-0000-0000-0000-000000000000" }),
    )
    .await
    .unwrap();
    let turn = OutcomeRepo::append_turn_in_tx(
        &mut tx,
        reviewer.id,
        None,
        None,
        "review",
        "completed",
        &json!({ "contractRevisionId": rev_id }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (_, detail) = call(
        &app,
        Method::GET,
        &format!("/api/v0/outcomes/{oid}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(detail["prereviewTurnId"], turn.id.to_string());
}

#[tokio::test]
async fn queued_human_receipt_respects_dependencies_and_retries() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-019-receipt", "receipt019").await;
    let bot = seed_bot(&app, "u-019-receipt", "PlanBot").await;
    let oid = create_standard(&app, &tok, bot, "Verify delivery", "receipt").await;
    let base = format!("/api/v0/outcomes/{oid}");
    let plan = json!({
        "contract": {
            "title": "Delivery",
            "goalStatement": "Verify delivery",
            "criteria": [{"ordinal": 1, "statement": "Delivery verified", "required": true}]
        },
        "plan": [
            {"key": "check", "title": "Check delivery", "executorType": "human", "criterionOrdinals": [1]},
            {"key": "sign", "title": "Sign off", "executorType": "human", "dependsOn": ["check"], "criterionOrdinals": [1]},
            {"key": "audit", "title": "Audit", "executorType": "human", "startAt": Utc::now() + Duration::days(1), "criterionOrdinals": [1]}
        ],
        "clientRequestId": "req-019-receipt-plan"
    });
    let (s, body) = call(
        &app,
        Method::POST,
        &format!("{base}/revisions"),
        &tok,
        Some(plan),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let (s, detail) = call(
        &app,
        Method::POST,
        &format!("{base}/revisions/1/approve"),
        &tok,
        Some(json!({
            "expectedRevision":1,"confirmationText":"ok","clientRequestId":"req-019-receipt-approve"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    assert_eq!(detail["workItems"][0]["status"], "ready", "{detail}");
    assert_eq!(detail["workItems"][1]["displayState"], "waiting_dependency");
    let first = detail["workItems"][0]["id"].as_str().unwrap();
    let second = detail["workItems"][1]["id"].as_str().unwrap();
    let future = detail["workItems"][2]["id"].as_str().unwrap();
    assert_eq!(detail["workItems"][2]["displayState"], "scheduled");
    let (s, body) = call(
        &app, Method::POST, &format!("/api/v0/work-items/{future}/receipts"), &tok,
        Some(json!({"text": "Too early", "expectedContractRevision": 1, "clientRequestId": "req-019-early"})),
    ).await;
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "human_work_item_not_active");

    // Recreate human rows persisted by the older planner.
    sqlx::query("UPDATE outcome_work_items SET status = 'queued' WHERE outcome_id = $1")
        .bind(oid.parse::<Uuid>().unwrap())
        .execute(&app.pool)
        .await
        .unwrap();
    let (_, detail) = call(&app, Method::GET, &base, &tok, None).await;
    assert_eq!(detail["workItems"][0]["displayState"], "ready");
    assert_eq!(detail["workItems"][1]["displayState"], "waiting_dependency");
    for action in ["start", "receipts"] {
        let (s, body) = call(
            &app,
            Method::POST,
            &format!("/api/v0/work-items/{second}/{action}"),
            &tok,
            Some(json!({
                "text": "Too soon",
                "expectedContractRevision": 1,
                "clientRequestId": format!("req-019-blocked-{action}")
            })),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "human_work_item_not_active");
    }

    let path = format!("/api/v0/work-items/{first}/receipts");
    let payload = json!({"text":"Checked", "expectedContractRevision":1,"clientRequestId":"req-019-human-submit"});
    let (s, body) = call(&app, Method::POST, &path, &tok, Some(payload.clone())).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let rid = body["receipt"]["id"].as_str().unwrap();
    let (_, replay) = call(&app, Method::POST, &path, &tok, Some(payload)).await;
    assert_eq!(replay["receipt"]["id"], rid);
    let (_, detail) = call(&app, Method::GET, &base, &tok, None).await;
    assert_eq!(detail["workItems"][0]["status"], "submitted");
    assert_eq!(detail["workItems"][1]["displayState"], "waiting_dependency");

    // A real receipt decision needs the owner. Once returned, it is no longer a
    // review, and the following task still cannot take a receipt.
    let pending = "/api/v0/outcomes?view=needs_me";
    let (_, list) = call(&app, Method::GET, pending, &tok, None).await;
    assert_eq!(find(&list, &oid).unwrap()["actionableHumanCount"], 1);
    let (s, body) = call(
        &app,
        Method::POST,
        &format!("{path}/{rid}/decide"),
        &tok,
        Some(json!({"decision":"reject","clientRequestId":"req-019-human-return"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (_, detail) = call(&app, Method::GET, &base, &tok, None).await;
    assert_eq!(detail["status"], "running");
    assert_eq!(detail["workItems"][0]["displayState"], "rejected");
    assert_eq!(detail["workItems"][1]["displayState"], "waiting_dependency");
    let (_, list) = call(&app, Method::GET, pending, &tok, None).await;
    assert!(find(&list, &oid).is_none());
    let (_, inbox) = call(
        &app,
        Method::GET,
        &format!("{base}/inbox?category=human_action_pending"),
        &tok,
        None,
    )
    .await;
    assert_eq!(inbox["items"], json!([]));

    let (s, body) = call(
        &app,
        Method::POST,
        &format!("/api/v0/work-items/{first}/start"),
        &tok,
        Some(json!({"expectedContractRevision":1,"clientRequestId":"req-019-human-restart"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (_, list) = call(&app, Method::GET, pending, &tok, None).await;
    assert_eq!(find(&list, &oid).unwrap()["actionableHumanCount"], 1);
    let (s, body) = call(
        &app, Method::POST, &path, &tok,
        Some(json!({"text":"Checked again","expectedContractRevision":1,"clientRequestId":"req-019-human-resubmit"})),
    ).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let rid = body["receipt"]["id"].as_str().unwrap();
    let (s, body) = call(
        &app,
        Method::POST,
        &format!("{path}/{rid}/decide"),
        &tok,
        Some(json!({
            "decision":"accept","clientRequestId":"req-019-human-accept"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let (_, list) = call(
        &app,
        Method::GET,
        &format!("{base}/work-items?status=queued"),
        &tok,
        None,
    )
    .await;
    assert_eq!(list["items"][0]["id"], second);
    assert_eq!(list["items"][0]["displayState"], "ready");
    let (s, body) = call(
        &app,
        Method::POST,
        &format!("/api/v0/work-items/{second}/start"),
        &tok,
        Some(json!({
            "expectedContractRevision":1,"clientRequestId":"req-019-human-start"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn human_attention_follows_prerequisites_and_start_times() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-019-ready", "ready019").await;
    let bot = seed_bot(&app, "u-019-ready", "PlanBot").await;
    let oid = create_standard(&app, &tok, bot, "Verify report", "ready").await;
    let id = oid.parse::<Uuid>().unwrap();
    let base = format!("/api/v0/outcomes/{oid}");
    let plan = json!({
        "contract": {
            "title": "Report", "goalStatement": "Verify report",
            "criteria": [{"ordinal": 1, "statement": "Report verified", "required": true}]
        },
        "plan": [
            {"key": "prepare", "title": "Prepare report", "botId": bot, "criterionOrdinals": [1]},
            {"key": "verify", "title": "Verify report", "executorType": "human",
             "dependsOn": ["prepare"], "criterionOrdinals": [1]},
            {"key": "audit", "title": "Audit", "executorType": "human",
             "startAt": Utc::now() + Duration::days(1), "criterionOrdinals": [1]}
        ],
        "clientRequestId": "req-019-ready-plan"
    });
    let (s, body) = call(
        &app,
        Method::POST,
        &format!("{base}/revisions"),
        &tok,
        Some(plan),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let (s, detail) = call(
        &app, Method::POST, &format!("{base}/revisions/1/approve"), &tok,
        Some(json!({"expectedRevision": 1, "confirmationText": "ok", "clientRequestId": "req-019-ready-approve"})),
    ).await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "running");
    let verify = detail["workItems"][1]["id"].as_str().unwrap();

    // Old rows should leave Needs Me immediately, without a new write to the goal.
    sqlx::query("UPDATE outcomes SET status = 'human_action_pending' WHERE id = $1")
        .bind(id)
        .execute(&app.pool)
        .await
        .unwrap();
    let get = async |path: String| {
        let (s, body) = call(&app, Method::GET, &path, &tok, None).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        body
    };
    let pending = "/api/v0/outcomes?view=needs_me";
    let inbox = format!("{base}/inbox?category=human_action_pending");
    assert_eq!(get(base.clone()).await["status"], "running");
    assert_eq!(
        find(&get("/api/v0/outcomes".into()).await, &oid).unwrap()["status"],
        "running"
    );
    assert!(find(&get(pending.into()).await, &oid).is_none());
    assert_eq!(get(inbox.clone()).await["items"], json!([]));

    let mut tx = app.pool.begin().await.unwrap();
    sqlx::query("UPDATE outcome_work_items SET status = 'completed' WHERE outcome_id = $1 AND plan_key = 'prepare'")
        .bind(id).execute(&mut *tx).await.unwrap();
    let updated = OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, "u-019-ready")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(updated.status, "human_action_pending");
    assert!(find(&get(pending.into()).await, &oid).is_some());
    assert_eq!(
        get(inbox.clone()).await["items"].as_array().unwrap().len(),
        1
    );

    let (s, body) = call(
        &app, Method::POST, &format!("/api/v0/work-items/{verify}/receipts"), &tok,
        Some(json!({"text": "Verified", "expectedContractRevision": 1, "autoAccept": true, "clientRequestId": "req-019-verify"})),
    ).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let list = get("/api/v0/outcomes".into()).await;
    let row = find(&list, &oid).unwrap();
    assert_eq!(row["status"], "running");
    assert!(row["scheduledAt"].is_string());
    assert!(find(&get(pending.into()).await, &oid).is_none());
    assert_eq!(get(inbox.clone()).await["items"], json!([]));

    // Simulate a start time elapsing with no recomputation of the persisted status.
    sqlx::query("UPDATE outcome_work_items SET scheduled_at = now() - interval '1 minute' WHERE outcome_id = $1 AND plan_key = 'audit'")
        .bind(id).execute(&app.pool).await.unwrap();
    assert_eq!(get(base).await["status"], "human_action_pending");
    assert!(find(&get(pending.into()).await, &oid).is_some());
    assert_eq!(get(inbox).await["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn owner_can_confirm_required_checks_and_accept_in_one_transaction() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-019-confirm", "confirm019").await;
    let bot = seed_bot(&app, "u-019-confirm", "PlanBot").await;
    let oid = create_standard(&app, &tok, bot, "Verify delivery", "confirm").await;
    let base = format!("/api/v0/outcomes/{oid}");
    let (s, body) = call(&app, Method::POST, &format!("{base}/revisions"), &tok, Some(json!({
        "contract": {
            "title": "Delivery", "goalStatement": "Verify delivery",
            "criteria": [
                {"ordinal":1,"statement":"Check scope","required":true},
                {"ordinal":2,"statement":"Check report","required":true},
                {"ordinal":3,"statement":"Optional appendix","required":false}
            ]
        },
        "plan":[{"key":"check","title":"Verify","executorType":"human","criterionOrdinals":[1,2,3]}],
        "clientRequestId":"req-019-confirm-plan"
    }))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let (s, detail) = call(&app, Method::POST, &format!("{base}/revisions/1/approve"), &tok,
        Some(json!({"expectedRevision":1,"confirmationText":"ok","clientRequestId":"req-019-confirm-approve"}))).await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    let wid = detail["workItems"][0]["id"].as_str().unwrap();
    let (s, body) = call(&app, Method::POST, &format!("/api/v0/work-items/{wid}/receipts"), &tok,
        Some(json!({"expectedContractRevision":1,"text":"Done","autoAccept":true,"clientRequestId":"req-019-confirm-deliver"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let (_, detail) = call(&app, Method::GET, &base, &tok, None).await;
    assert_eq!(detail["status"], "review_pending", "{detail}");
    let ids: Vec<_> = detail["criteria"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["required"] == true)
        .map(|c| c["id"].clone())
        .collect();
    assert_eq!(ids.len(), 2);
    let path = format!("{base}/acceptance");
    let approve = |key: &str| json!({"expectedRevision":detail["revision"],"decision":"approve","clientRequestId":format!("req-019-confirm-{key}")});
    let (s, body) = call(&app, Method::POST, &path, &tok, Some(approve("legacy"))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["code"], "review_incomplete");
    let mut partial = approve("partial");
    partial["confirmedCriterionIds"] = json!([ids[0]]);
    let (s, body) = call(&app, Method::POST, &path, &tok, Some(partial)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (_, unchanged) = call(&app, Method::GET, &base, &tok, None).await;
    assert_eq!(unchanged["reviews"], json!([]));
    // A decision made from an older snapshot must never overwrite a failed check.
    for result in ["FAIL", "UNVERIFIED"] {
        let (s, body) = call(
            &app,
            Method::POST,
            &format!("{base}/reviews"),
            &tok,
            Some(json!({
                "expectedRevision":detail["revision"],
                "results":[{"criterionId":ids[1],"result":result}],
                "clientRequestId":format!("req-019-review-{result}")
            })),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        if result == "FAIL" {
            let mut stale = approve("stale");
            stale["confirmedCriterionIds"] = json!(ids);
            let (s, body) = call(&app, Method::POST, &path, &tok, Some(stale)).await;
            assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(body["error"]["code"], "review_incomplete");
        }
    }
    let mut complete = approve("all");
    complete["confirmedCriterionIds"] = json!(ids);
    for _ in 0..2 {
        let (s, body) = call(&app, Method::POST, &path, &tok, Some(complete.clone())).await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "accepted");
    }
    let (_, accepted) = call(&app, Method::GET, &base, &tok, None).await;
    let reviews = accepted["reviews"].as_array().unwrap();
    assert_eq!(reviews.len(), 4);
    for id in ids {
        let passes: Vec<_> = reviews
            .iter()
            .filter(|r| r["criterion_id"] == id && r["result"] == "PASS")
            .collect();
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0]["user_confirmed"], true);
        assert!(!passes[0]["evidence_ids"].as_array().unwrap().is_empty());
    }
}
