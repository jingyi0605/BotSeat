//! Full Spec 006 (`FP-038` .. `FP-045`) language-agnostic HTTP/PG17 end-to-end
//! blackbox & negative security test suite.

mod common;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, OutcomeOutputKind, SessionSource, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, OutcomeOutput, User};
use botseat_db::{BotRepo, IdentityRepo, OutcomeRepo, hash_password_argon2id};
use chrono::{Duration, Utc};
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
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
    let token_hash = botseat_core::sha256_hex(raw_token.as_bytes());
    id_repo
        .upsert_session(&botseat_core::models::Session {
            id: format!("sess-{}", Uuid::new_v4().simple()),
            user_id: user_id.to_owned(),
            token_hash,
            source: SessionSource::Local,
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

fn authed_req(method: Method, uri: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(json_body) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder
            .body(Body::from(serde_json::to_vec(&json_body).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

#[tokio::test]
async fn fp038_unified_model_intake_convert_actions_note_memory_sync() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-fp038", "alice").await;
    let bot_id = seed_bot(&app, "u-fp038", "AlphaBot").await;
    let now = Utc::now();

    // 1. Validation: standard without botId -> 400 outcome_bot_required
    let resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "standard",
                "title": "Missing Bot",
                "clientRequestId": "req-missing-bot-001"
            })),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(resp).await["error"]["code"],
        "outcome_bot_required"
    );

    // 2. Validation: syncToMemory on non-note -> 400 invalid_outcome_kind
    let resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "todo",
                "title": "Buy milk",
                "syncToMemory": true,
                "clientRequestId": "req-bad-sync-001"
            })),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(resp).await["error"]["code"],
        "invalid_outcome_kind"
    );

    // 3. Create note with syncToMemory = true -> writes <= 500 char summary to memory_facts(user:notes)
    let long_desc = "X".repeat(800);
    let note_payload = json!({
        "kind": "note",
        "title": "Architecture Memo",
        "description": long_desc,
        "syncToMemory": true,
        "tags": ["arch"],
        "clientRequestId": "req-create-note-001"
    });
    let resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(note_payload.clone()),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let note_body = response_json(resp).await;
    let note_id = note_body["id"].as_str().unwrap().to_owned();

    // Idempotent replay returns exact same ID; different payload with same clientRequestId returns 409
    let replay = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(note_payload),
        ))
        .await;
    assert_eq!(replay.status(), StatusCode::CREATED);
    assert_eq!(response_json(replay).await["id"], note_id);

    let conflict = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "note",
                "title": "Different Title",
                "clientRequestId": "req-create-note-001"
            })),
        ))
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(conflict).await["error"]["code"],
        "idempotency_conflict"
    );

    // Check memory_facts synced with bounded <= 500 char summary
    let fact: String = sqlx::query_scalar(
        "SELECT fact FROM memory_facts WHERE source_outcome_id = $1 AND namespace = 'user:notes' AND deleted_at IS NULL",
    )
    .bind(Uuid::parse_str(&note_id).unwrap())
    .fetch_one(&app.pool)
    .await
    .expect("note memory fact");
    assert!(fact.chars().count() <= 500);

    // Cancel note -> memory fact soft-deleted; unarchive -> restored to active & memory rebuilt!
    let cancel_resp = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{note_id}/actions"),
            &tok,
            Some(json!({ "action": "cancel", "clientRequestId": "req-note-cancel-001" })),
        ))
        .await;
    assert_eq!(cancel_resp.status(), StatusCode::OK);
    let active_facts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM memory_facts WHERE source_outcome_id = $1 AND deleted_at IS NULL",
    )
    .bind(Uuid::parse_str(&note_id).unwrap())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(active_facts, 0);

    let unarch_resp = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{note_id}/actions"),
            &tok,
            Some(json!({ "action": "unarchive", "clientRequestId": "req-note-unarch-001" })),
        ))
        .await;
    assert_eq!(unarch_resp.status(), StatusCode::OK);
    assert_eq!(response_json(unarch_resp).await["status"], "active");
    let rebuilt_facts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM memory_facts WHERE source_outcome_id = $1 AND deleted_at IS NULL",
    )
    .bind(Uuid::parse_str(&note_id).unwrap())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(rebuilt_facts, 1);

    // 4. Intake (202) + ClassifyOutcome (single_convert -> todo directly open; split_from_note -> children)
    let intake_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/intake",
            &tok,
            Some(json!({
                "text": "Call supplier tomorrow and prepare Q4 slides",
                "botId": bot_id,
                "clientRequestId": "req-intake-001"
            })),
        ))
        .await;
    assert_eq!(intake_resp.status(), StatusCode::ACCEPTED);
    let intake_id = response_json(intake_resp).await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let split_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "ClassifyOutcome",
                "outcome_id": intake_id,
                "strategy": "split_from_note",
                "split_items": [
                    { "kind": "todo", "title": "Call supplier" },
                    { "kind": "explore_idea", "title": "Q4 slides brainstorm" }
                ]
            })),
        ))
        .await;
    assert_eq!(split_resp.status(), StatusCode::OK);
    let split_json = response_json(split_resp).await;
    assert_eq!(split_json["children"][0]["status"], "open"); // direct open, NOT suggested
    assert_eq!(split_json["children"][0]["parentOutcomeId"], intake_id);

    // 5. Convert explore_idea -> standard (202 with autoPlan) preserving outcomeId
    let idea_id = split_json["children"][1]["id"].as_str().unwrap().to_owned();
    let conv_resp = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{idea_id}/convert"),
            &tok,
            Some(json!({
                "targetKind": "standard",
                "expectedRevision": 1,
                "botId": bot_id,
                "clientRequestId": "req-convert-idea-001"
            })),
        ))
        .await;
    assert_eq!(conv_resp.status(), StatusCode::ACCEPTED);
    let conv_json = response_json(conv_resp).await;
    assert_eq!(conv_json["id"], idea_id);
    assert_eq!(conv_json["kind"], "standard");
    assert_eq!(conv_json["status"], "planning");

    // 6. Query validation: from >= to & corrupt cursor -> 400 invalid_outcome_query
    let bad_q = app
        .send(authed_req(
            Method::GET,
            &format!(
                "/api/v0/outcomes?from={}&to={}",
                (now + Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            ),
            &tok,
            None,
        ))
        .await;
    assert_eq!(bad_q.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_q).await["error"]["code"],
        "invalid_outcome_query"
    );

    let bad_cur = app
        .send(authed_req(
            Method::GET,
            "/api/v0/outcomes?cursor=not-valid-cursor===",
            &tok,
            None,
        ))
        .await;
    assert_eq!(bad_cur.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_cur).await["error"]["code"],
        "invalid_outcome_query"
    );
}

#[tokio::test]
async fn fp039_planning_contract_freeze_orthogonal_schedule_and_enterprise_model_guard() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-fp039", "bob").await;
    let bot_id = seed_bot(&app, "u-fp039", "PlannerBot").await;

    // 1. Create standard outcome (autoPlan = false for deterministic step-by-step check)
    let create_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "standard",
                "title": "Launch Pricing Page",
                "botId": bot_id,
                "autoPlan": false,
                "clientRequestId": "req-fp039-create-1"
            })),
        ))
        .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let outcome_id = response_json(create_resp).await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. research_readonly tool guard: allows SavePlan, rejects external writes & ApproveContract
    let allow_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "CheckThreadToolAccess",
                "role": "planner",
                "mode": "contract_plan",
                "outcome_status": "planning",
                "tool_name": "SavePlan",
                "is_readonly_mcp_or_knowledge": false,
                "is_external_side_effect": false
            })),
        ))
        .await;
    assert_eq!(allow_resp.status(), StatusCode::OK);

    let block_ext = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "CheckThreadToolAccess",
                "role": "planner",
                "mode": "contract_plan",
                "outcome_status": "planning",
                "tool_name": "WriteExternalSystem",
                "is_readonly_mcp_or_knowledge": false,
                "is_external_side_effect": true
            })),
        ))
        .await;
    assert_eq!(block_ext.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(block_ext).await["error"]["code"],
        "readonly_action_forbidden"
    );

    // 3. Create contract revision with blocking conflict -> cannot approve (409 planning_conflict)
    let bad_rev = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{outcome_id}/revisions"),
            &tok,
            Some(json!({
                "contract": {
                    "title": "Pricing Page",
                    "goalStatement": "Ship pricing page",
                    "boundaries": { "included": ["Stripe"], "excluded": ["Stripe"] },
                    "criteria": [{ "ordinal": 1, "statement": "Live URL returns 200", "required": true }]
                },
                "clientRequestId": "req-fp039-rev-bad"
            })),
        ))
        .await;
    assert_eq!(bad_rev.status(), StatusCode::CREATED);

    let approve_bad = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{outcome_id}/revisions/1/approve"),
            &tok,
            Some(json!({
                "expectedRevision": 1,
                "confirmationText": "I approve",
                "clientRequestId": "req-fp039-app-bad"
            })),
        ))
        .await;
    assert_eq!(approve_bad.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(approve_bad).await["error"]["code"],
        "planning_conflict"
    );

    // 4. Create clean revision 2 with DAG plan; duplicate content -> 409 contract_unchanged
    let good_rev_payload = json!({
        "baseRevision": 1,
        "contract": {
            "title": "Pricing Page v2",
            "goalStatement": "Ship pricing page with Stripe checkout",
            "boundaries": { "included": ["Stripe"], "excluded": ["Enterprise billing"] },
            "criteria": [
                { "ordinal": 1, "statement": "Checkout passes automated test", "required": true, "verificationMethod": "deterministic_check" }
            ]
        },
        "plan": [
            {
                "key": "build_ui",
                "title": "Build pricing UI",
                "botId": bot_id,
                "criterionOrdinals": [1],
                "estimateMinutes": 60
            },
            {
                "key": "verify_checkout",
                "title": "Verify checkout",
                "botId": bot_id,
                "dependsOn": ["build_ui"],
                "criterionOrdinals": [1],
                "estimateMinutes": 30
            }
        ],
        "clientRequestId": "req-fp039-rev-good"
    });
    let good_rev = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{outcome_id}/revisions"),
            &tok,
            Some(good_rev_payload.clone()),
        ))
        .await;
    assert_eq!(good_rev.status(), StatusCode::CREATED);
    let rev2_hash = response_json(good_rev).await["revision"]["deliverables"]["contentHash"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut dup_payload = good_rev_payload;
    dup_payload["baseRevision"] = json!(2);
    dup_payload["clientRequestId"] = json!("req-fp039-rev-dup");
    let dup_rev = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{outcome_id}/revisions"),
            &tok,
            Some(dup_payload),
        ))
        .await;
    assert_eq!(dup_rev.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(dup_rev).await["error"]["code"],
        "contract_unchanged"
    );

    // 5. Approve revision 2 -> freezes contract & creates 2 work items
    let app_ok = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{outcome_id}/revisions/2/approve"),
            &tok,
            Some(json!({
                "expectedRevision": 1,
                "confirmationText": "Approved v2",
                "clientRequestId": "req-fp039-app-ok"
            })),
        ))
        .await;
    assert_eq!(app_ok.status(), StatusCode::OK);
    let detail = response_json(app_ok).await;
    assert_eq!(detail["currentContractRevision"], 2);
    let wi_id = detail["workItems"][0]["id"].as_str().unwrap().to_owned();

    // 6. Orthogonal schedule edits (`/due`, `/work-items/:wid/schedule`, `DeferWorkItem`) MUST NOT alter contract revision or hash!
    let due_resp = app
        .send(authed_req(
            Method::PUT,
            &format!("/api/v0/outcomes/{outcome_id}/due"),
            &tok,
            Some(json!({
                "dueAt": (Utc::now() + Duration::days(5)).to_rfc3339(),
                "clientRequestId": "req-fp039-due-001"
            })),
        ))
        .await;
    assert_eq!(due_resp.status(), StatusCode::OK);

    let sched_resp = app
        .send(authed_req(
            Method::PUT,
            &format!("/api/v0/outcomes/{outcome_id}/work-items/{wi_id}/schedule"),
            &tok,
            Some(json!({
                "scheduledAt": (Utc::now() + Duration::hours(4)).to_rfc3339(),
                "estimateMinutes": 90,
                "clientRequestId": "req-fp039-sched-001"
            })),
        ))
        .await;
    assert_eq!(sched_resp.status(), StatusCode::OK);

    let defer_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "DeferWorkItem",
                "outcome_id": outcome_id,
                "work_item_id": wi_id,
                "resume_at": (Utc::now() + Duration::hours(6)).to_rfc3339(),
                "resume_note": "Waiting for staging window"
            })),
        ))
        .await;
    assert_eq!(defer_resp.status(), StatusCode::OK);

    // Verify contract revision count (still 2), approved rev (still 2), and contentHash unchanged!
    let revs_resp = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{outcome_id}/revisions"),
            &tok,
            None,
        ))
        .await;
    let revs = response_json(revs_resp).await;
    assert_eq!(revs["revisions"].as_array().unwrap().len(), 2);
    assert_eq!(revs["revisions"][1]["status"], "approved");
    assert_eq!(
        revs["revisions"][1]["deliverables"]["contentHash"],
        rev2_hash
    );

    // 7. Mark work item `running` -> schedule edit rejected (`409 schedule_not_editable`) & SavePlan mutation rejected (`409 plan_task_locked`)
    sqlx::query("UPDATE outcome_work_items SET status = 'running' WHERE id = $1")
        .bind(Uuid::parse_str(&wi_id).unwrap())
        .execute(&app.pool)
        .await
        .unwrap();

    let locked_sched = app
        .send(authed_req(
            Method::PUT,
            &format!("/api/v0/outcomes/{outcome_id}/work-items/{wi_id}/schedule"),
            &tok,
            Some(json!({
                "scheduledAt": (Utc::now() + Duration::hours(8)).to_rfc3339(),
                "clientRequestId": "req-fp039-sched-locked"
            })),
        ))
        .await;
    assert_eq!(locked_sched.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(locked_sched).await["error"]["code"],
        "schedule_not_editable"
    );

    let locked_plan = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "SavePlan",
                "outcome_id": outcome_id,
                "contract_revision": 2,
                "tasks": [
                    { "key": "build_ui", "title": "CHANGED TITLE", "botId": bot_id, "criterionOrdinals": [1] }
                ]
            })),
        ))
        .await;
    assert_eq!(locked_plan.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(locked_plan).await["error"]["code"],
        "plan_task_locked"
    );

    // 8. Enterprise space rejects custom modelOverride with 403 enterprise_model_managed_by_hub
    let ent_app = TestApp::new_enterprise("ent-acme", None).await;
    let ent_tok = seed_user_and_token(&ent_app, "emp-1", "emp1").await;
    let ent_bot = seed_bot(&ent_app, "emp-1", "EntBot").await;
    let mut req = authed_req(
        Method::POST,
        "/api/v0/outcomes",
        &ent_tok,
        Some(json!({
            "kind": "standard",
            "title": "Enterprise Goal",
            "botId": ent_bot,
            "modelOverride": "my-custom-openai/gpt-5",
            "clientRequestId": "req-ent-model-001"
        })),
    );
    req.headers_mut().insert(
        "x-botseat-client-capabilities",
        ENTERPRISE_CAPS_HEADER.parse().unwrap(),
    );
    let ent_resp = ent_app.send(req).await;
    assert_eq!(ent_resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(ent_resp).await["error"]["code"],
        "enterprise_model_managed_by_hub"
    );
}

#[tokio::test]
async fn fp040_fp041_fp042_full_delivery_acceptance_and_negative_security() {
    let app = TestApp::new_personal().await;
    let owner_tok = seed_user_and_token(&app, "u-owner", "owner").await;
    let other_tok = seed_user_and_token(&app, "u-other", "other").await;
    let bot_id = seed_bot(&app, "u-owner", "DeliveryBot").await;

    // Upload a real asset for human receipt & evidence
    let asset_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v0/assets")
        .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "mimeType": "text/plain",
                "fileName": "signed-receipt.txt",
                "bytesBase64": "c2lnbmVkLWJ5LW93bmVy"
            }))
            .unwrap(),
        ))
        .unwrap();
    let asset_resp = app.send(asset_req).await;
    assert_eq!(asset_resp.status(), StatusCode::CREATED);
    let asset_sha = response_json(asset_resp).await["sha256"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Create standard outcome -> create revision -> approve
    let create = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &owner_tok,
            Some(json!({
                "kind": "standard",
                "title": "Signed Vendor Contract",
                "botId": bot_id,
                "autoPlan": false,
                "clientRequestId": "req-deliv-create-1"
            })),
        ))
        .await;
    let oid = response_json(create).await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let rev = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions"),
            &owner_tok,
            Some(json!({
                "contract": {
                    "title": "Vendor Contract",
                    "goalStatement": "Finalize vendor agreement",
                    "criteria": [
                        { "ordinal": 1, "statement": "Contract signed", "required": true, "verificationMethod": "human_review" }
                    ]
                },
                "clientRequestId": "req-deliv-rev-1"
            })),
        ))
        .await;
    assert_eq!(rev.status(), StatusCode::CREATED);
    let crit_id = response_json(rev).await["criteria"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let approved = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
            &owner_tok,
            Some(json!({
                "expectedRevision": 1,
                "confirmationText": "Approve",
                "clientRequestId": "req-deliv-app-1"
            })),
        ))
        .await;
    assert_eq!(approved.status(), StatusCode::OK);
    let agent_wi_id = response_json(approved).await["workItems"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. RequestOutcomeDecision with 5 options + injected credentialGrant -> truncated to 4, grant stripped
    let dec_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &owner_tok,
            Some(json!({
                "tool": "RequestOutcomeDecision",
                "outcome_id": oid,
                "work_item_id": agent_wi_id,
                "reason_code": "scope_exceeded",
                "problem_summary": "Vendor requires wet signature",
                "options": [
                    {
                        "optionId": "manual_sign",
                        "label": "Sign manually",
                        "resolutionEffect": "manual_action",
                        "manualActionSnapshot": {
                            "title": "Sign vendor PDF",
                            "purpose": "Wet signature required",
                            "evidenceRequirements": [{ "id": "signed_file", "kind": "asset", "required": true, "criterionOrdinal": 1 }]
                        },
                        "credentialGrant": { "hack": "must_be_stripped" }
                    },
                    { "optionId": "opt2", "label": "Continue", "resolutionEffect": "plan_only" },
                    { "optionId": "opt3", "label": "Cancel", "resolutionEffect": "cancel_branch" },
                    { "optionId": "opt4", "label": "Keep", "resolutionEffect": "plan_only" },
                    { "optionId": "opt5", "label": "Truncated", "resolutionEffect": "plan_only" }
                ]
            })),
        ))
        .await;
    assert_eq!(dec_resp.status(), StatusCode::OK);
    let dec_json = response_json(dec_resp).await;
    assert_eq!(dec_json["truncatedOptionCount"], 1);
    assert!(
        dec_json["decision"]["options"][0]
            .get("credentialGrant")
            .is_none()
    );
    let dec_id = dec_json["decision"]["id"].as_str().unwrap().to_owned();

    // Present decision (`open` -> `presented`) & resolve with forged resolutionEffect ignored
    let pres = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/decisions/{dec_id}"),
            &owner_tok,
            None,
        ))
        .await;
    assert_eq!(response_json(pres).await["status"], "presented");

    let res = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/decisions/{dec_id}/resolve"),
            &owner_tok,
            Some(json!({
                "optionId": "manual_sign",
                "resolutionEffect": "cancel_branch", // FORGED — must be ignored!
                "expectedContractRevision": 1,
                "clientRequestId": "req-dec-resolve-1"
            })),
        ))
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let res_json = response_json(res).await;
    assert_eq!(res_json["resolutionEffect"], "manual_action");
    let human_wi_id = res_json["effectResult"]["humanWorkItemId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Duplicate resolve with new clientRequestId -> 409
    let dup_res = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/decisions/{dec_id}/resolve"),
            &owner_tok,
            Some(json!({
                "optionId": "manual_sign",
                "expectedContractRevision": 1,
                "clientRequestId": "req-dec-resolve-2"
            })),
        ))
        .await;
    assert_eq!(dup_res.status(), StatusCode::CONFLICT);

    // 3. Human Action Card: start -> pause (draft saved) -> receipt missing asset 404 -> missing evidence 422 -> valid receipt wakes agent work item!
    let start_resp = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/work-items/{human_wi_id}/start"),
            &owner_tok,
            Some(json!({ "expectedContractRevision": 1, "clientRequestId": "req-h-start-1" })),
        ))
        .await;
    assert_eq!(start_resp.status(), StatusCode::OK);

    let pause_resp = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/work-items/{human_wi_id}/pause"),
            &owner_tok,
            Some(json!({
                "expectedContractRevision": 1,
                "currentStepId": "step-1",
                "draftSummary": "Printed PDF",
                "clientRequestId": "req-h-pause-1"
            })),
        ))
        .await;
    assert_eq!(pause_resp.status(), StatusCode::OK);
    assert_eq!(
        response_json(pause_resp).await["card"]["draft"]["currentStepId"],
        "step-1"
    );

    // Missing asset -> 404 receipt_asset_not_found
    let bad_asset = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/work-items/{human_wi_id}/receipts"),
            &owner_tok,
            Some(json!({
                "assetRefs": [format!("asset:{}", "f".repeat(64))],
                "clientRequestId": "req-h-rec-404"
            })),
        ))
        .await;
    assert_eq!(bad_asset.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response_json(bad_asset).await["error"]["code"],
        "receipt_asset_not_found"
    );

    // Missing required asset evidence -> 422 human_evidence_missing
    let missing_ev = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/work-items/{human_wi_id}/receipts"),
            &owner_tok,
            Some(json!({
                "text": "I signed it without attaching file",
                "clientRequestId": "req-h-rec-422"
            })),
        ))
        .await;
    assert_eq!(missing_ev.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response_json(missing_ev).await["error"]["code"],
        "human_evidence_missing"
    );

    // Valid receipt with autoAccept = true -> creates human_confirmed evidence & wakes waiting_human agent work item!
    let ok_rec = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/work-items/{human_wi_id}/receipts"),
            &owner_tok,
            Some(json!({
                "text": "Signed and scanned",
                "assetRefs": [format!("asset:{asset_sha}")],
                "autoAccept": true,
                "clientRequestId": "req-h-rec-ok"
            })),
        ))
        .await;
    assert_eq!(ok_rec.status(), StatusCode::CREATED);
    assert_eq!(response_json(ok_rec).await["wokeWorkItemId"], agent_wi_id);

    // Knowledge read blocks traversal (`403 readonly_action_forbidden`)
    let trav = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/knowledge/read"),
            &owner_tok,
            Some(json!({ "reference": "workspace:../../etc/passwd" })),
        ))
        .await;
    assert_eq!(trav.status(), StatusCode::FORBIDDEN);

    // 4. Deliverable task single rejection guard (private note never leaked to rework work item)
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'completed', completed_at = now() WHERE id = $1",
    )
    .bind(Uuid::parse_str(&agent_wi_id).unwrap())
    .execute(&app.pool)
    .await
    .unwrap();

    let rej1 = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &owner_tok,
            Some(json!({
                "tool": "ReviewTaskResult",
                "outcome_id": oid,
                "work_item_id": agent_wi_id,
                "verdict": "reject",
                "findings": ["Missing annex B"],
                "note": "SECRET_REVIEWER_NOTE_DO_NOT_LEAK"
            })),
        ))
        .await;
    assert_eq!(rej1.status(), StatusCode::OK);
    let rework_id = response_json(rej1).await["spawnedReworkId"]
        .as_str()
        .unwrap()
        .to_owned();
    let rework_instr: String =
        sqlx::query_scalar("SELECT instructions FROM outcome_work_items WHERE id = $1")
            .bind(Uuid::parse_str(&rework_id).unwrap())
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(!rework_instr.contains("SECRET_REVIEWER_NOTE_DO_NOT_LEAK"));

    // Second rejection on same work item -> 409 review_reject_exhausted
    let rej2 = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &owner_tok,
            Some(json!({
                "tool": "ReviewTaskResult",
                "outcome_id": oid,
                "work_item_id": agent_wi_id,
                "verdict": "reject",
                "findings": ["Another finding"]
            })),
        ))
        .await;
    assert_eq!(rej2.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(rej2).await["error"]["code"],
        "review_reject_exhausted"
    );

    // Complete rework work item so outcome is ready for prereview & acceptance
    sqlx::query(
        "UPDATE outcome_work_items SET status = 'completed', completed_at = now() WHERE id = $1",
    )
    .bind(Uuid::parse_str(&rework_id).unwrap())
    .execute(&app.pool)
    .await
    .unwrap();

    // 5. SubmitPrereview -> adopt-prereview -> Negative security checks (Bot, handover successor, non-owner -> 403)
    let pr = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &owner_tok,
            Some(json!({
                "tool": "SubmitPrereview",
                "outcome_id": oid,
                "report": {
                    "headline": "合同签字回执已完备，建议验收",
                    "bullets": ["签字回执已核验", "返工已完成"],
                    "criteria": [{ "criterionId": crit_id, "verdict": "likely_pass" }]
                }
            })),
        ))
        .await;
    assert_eq!(pr.status(), StatusCode::OK);
    let pr_turn_id = response_json(pr).await["turn"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let cur_outcome = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}"),
            &owner_tok,
            None,
        ))
        .await;
    let cur_rev = response_json(cur_outcome).await["revision"]
        .as_i64()
        .unwrap();

    // Non-owner, Bot actor, and handover-only successor MUST all get 403 outcome_acceptance_forbidden!
    let non_owner_acc = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/acceptance"),
            &other_tok,
            Some(json!({
                "decision": "approve",
                "expectedRevision": cur_rev,
                "clientRequestId": "req-sec-nonowner"
            })),
        ))
        .await;
    assert_eq!(non_owner_acc.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(non_owner_acc).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    let mut handover_req = authed_req(
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/acceptance"),
        &owner_tok,
        Some(json!({
            "decision": "approve",
            "expectedRevision": cur_rev,
            "clientRequestId": "req-sec-handover"
        })),
    );
    handover_req
        .headers_mut()
        .insert("x-botseat-via-bot-handover-only", "true".parse().unwrap());
    let handover_acc = app.send(handover_req).await;
    assert_eq!(handover_acc.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(handover_acc).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    let mut bot_req = authed_req(
        Method::POST,
        &format!("/api/v0/outcomes/{oid}/acceptance"),
        &owner_tok,
        Some(json!({
            "decision": "approve",
            "expectedRevision": cur_rev,
            "clientRequestId": "req-sec-bot"
        })),
    );
    bot_req
        .headers_mut()
        .insert("x-botseat-actor-kind", "bot".parse().unwrap());
    let bot_acc = app.send(bot_req).await;
    assert_eq!(bot_acc.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bot_acc).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    // Owner adopts prereview and approves final acceptance -> accepted!
    let adopt = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/reviews/adopt-prereview"),
            &owner_tok,
            Some(json!({
                "expectedRevision": cur_rev,
                "turnId": pr_turn_id,
                "clientRequestId": "req-adopt-pr-1"
            })),
        ))
        .await;
    assert_eq!(adopt.status(), StatusCode::OK);

    let accept_ok = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/acceptance"),
            &owner_tok,
            Some(json!({
                "decision": "approve",
                "expectedRevision": cur_rev,
                "clientRequestId": "req-accept-final-1"
            })),
        ))
        .await;
    assert_eq!(accept_ok.status(), StatusCode::OK);
    let acc_json = response_json(accept_ok).await;
    assert_eq!(acc_json["status"], "accepted");
    assert!(acc_json["acceptedAt"].is_string());

    // 6. Auto-accept rule: blank binding rejected 400; bound bot promotes SuggestTodo -> open & increments matchCount
    let bad_rule = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/auto-accept-rules",
            &owner_tok,
            Some(json!({ "name": "Invalid Rule" })),
        ))
        .await;
    assert_eq!(bad_rule.status(), StatusCode::BAD_REQUEST);

    let rule_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/auto-accept-rules",
            &owner_tok,
            Some(json!({ "name": "Trust DeliveryBot", "botId": bot_id })),
        ))
        .await;
    assert_eq!(rule_resp.status(), StatusCode::CREATED);

    let sug_resp = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &owner_tok,
            Some(json!({
                "tool": "SuggestTodo",
                "title": "Follow up with vendor finance",
                "bot_id": bot_id
            })),
        ))
        .await;
    assert_eq!(sug_resp.status(), StatusCode::OK);
    let sug_json = response_json(sug_resp).await;
    assert_eq!(sug_json["outcome"]["status"], "open");
    assert_eq!(sug_json["acceptedBy"], "rule");

    let rules_list = app
        .send(authed_req(
            Method::GET,
            "/api/v0/outcomes/auto-accept-rules",
            &owner_tok,
            None,
        ))
        .await;
    assert_eq!(
        response_json(rules_list).await["rules"][0]["match_count"],
        1
    );
}

#[tokio::test]
async fn fp043_fp044_fp045_recovery_overview_library_materialize_and_event_channel_isolation() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-full", "carol").await;
    let bot_id = seed_bot(&app, "u-full", "OpsBot").await;

    // 1. Create standard outcome + approve + simulate stalled running work item
    let create = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "standard",
                "title": "Nightly ETL Audit",
                "botId": bot_id,
                "autoPlan": false,
                "clientRequestId": "req-etl-create-1"
            })),
        ))
        .await;
    let oid = response_json(create).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let oid_uuid = Uuid::parse_str(&oid).unwrap();

    let _ = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions"),
            &tok,
            Some(json!({
                "contract": {
                    "title": "ETL Audit",
                    "goalStatement": "Export ETL report",
                    "criteria": [{ "ordinal": 1, "statement": "CSV generated", "required": true }]
                },
                "clientRequestId": "req-etl-rev-1"
            })),
        ))
        .await;
    let app_resp = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
            &tok,
            Some(json!({
                "expectedRevision": 1,
                "confirmationText": "Go",
                "clientRequestId": "req-etl-app-1"
            })),
        ))
        .await;
    let wid = response_json(app_resp).await["workItems"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Simulate crashed running work item & failed mobile push delivery
    sqlx::query("UPDATE outcome_work_items SET status = 'running' WHERE id = $1")
        .bind(Uuid::parse_str(&wid).unwrap())
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, entity_id, payload, status, attempts, last_error)
        VALUES ($1, 'apns:dev1', 'goal.updated', $2, '{}'::jsonb, 'failed', 3, 'HTTP 410 Unregistered token raw-secret-xyz')
        "#,
    )
    .bind(new_uuid_v7())
    .bind(&oid)
    .execute(&app.pool)
    .await
    .unwrap();

    // GET /recovery exposes sanitized error code (never raw secret)
    let rec_get = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/recovery"),
            &tok,
            None,
        ))
        .await;
    let rec_json = response_json(rec_get).await;
    assert_eq!(
        rec_json["pushFailures"][0]["errorCode"],
        "push_device_token_invalid"
    );
    assert!(!rec_json.to_string().contains("raw-secret-xyz"));

    // POST /reconcile recovers stalled item & increments recoveryCount
    let reconcile = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/reconcile"),
            &tok,
            Some(json!({ "clientRequestId": "req-reconcile-001" })),
        ))
        .await;
    assert_eq!(reconcile.status(), StatusCode::OK);
    let rec2 = response_json(reconcile).await;
    assert_eq!(rec2["recoveryCount"], 1);
    assert_eq!(rec2["reconciledWorkItemIds"][0], wid);

    // Attention sampling + metrics + read-only brief & results-summary
    let att = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/attention"),
            &tok,
            Some(json!({
                "surface": "review",
                "seconds": 42.5,
                "clientRequestId": "req-att-sample-1"
            })),
        ))
        .await;
    assert_eq!(att.status(), StatusCode::OK);
    assert_eq!(response_json(att).await["totalSeconds"], 42.5);

    let metrics = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/metrics"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(response_json(metrics).await["recoveryCount"], 1);

    let brief = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/brief"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(response_json(brief).await["readOnly"], true);

    let rsum = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/revisions/1/results-summary"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(response_json(rsum).await["readOnly"], true);

    // Work threads + transcript + stop
    let wthreads = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/work-threads/{bot_id}?archived=false"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(
        response_json(wthreads).await["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let transcript = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/work-items/{wid}/transcript?limit=10"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(transcript.status(), StatusCode::OK);

    // 2. FP-044: CreateTodo authorization guard (`403 todo_authorization_required`) + Needs-Me todo & scheduled_once aggregation
    let chan_id = new_uuid_v7();
    sqlx::query("INSERT INTO channels (id, kind, name) VALUES ($1, 'bot_dm', 'DM')")
        .bind(chan_id)
        .execute(&app.pool)
        .await
        .unwrap();

    let unauth_todo = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "CreateTodo",
                "title": "Unauthorized open todo",
                "channel_id": chan_id
            })),
        ))
        .await;
    assert_eq!(unauth_todo.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(unauth_todo).await["error"]["code"],
        "todo_authorization_required"
    );

    // Insert real owner message -> CreateTodo succeeds
    let msg_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_messages (id, channel_id, sender_kind, content) VALUES ($1, $2, 'user', 'Remind me to pay invoice')",
    )
    .bind(msg_id)
    .bind(chan_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let auth_todo = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "CreateTodo",
                "title": "Pay invoice",
                "channel_id": chan_id,
                "owner_message_id": msg_id,
                "due_at": (Utc::now() - Duration::minutes(10)).to_rfc3339()
            })),
        ))
        .await;
    assert_eq!(auth_todo.status(), StatusCode::OK);

    // Add scheduled_once outcome -> appears in /needs-me `upcomingTodos` with reason `auto_run`
    let sched_once = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "scheduled_once",
                "title": "Send weekly digest",
                "botId": bot_id,
                "description": "Email digest to team",
                "scheduledAt": (Utc::now() + Duration::hours(12)).to_rfc3339(),
                "clientRequestId": "req-sched-once-1"
            })),
        ))
        .await;
    assert_eq!(sched_once.status(), StatusCode::CREATED);

    let needs_me = app
        .send(authed_req(Method::GET, "/api/v0/needs-me", &tok, None))
        .await;
    let nm_json = response_json(needs_me).await;
    assert_eq!(nm_json["todoDigest"]["overdue"], 1);
    assert!(
        nm_json["upcomingTodos"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["reason"] == "auto_run")
    );

    // 3. Event channel isolation: public `/api/v0/events/poll` NEVER leaks `outcome.*`, ONLY emits `goal.*`!
    let poll = app
        .send(authed_req(
            Method::GET,
            "/api/v0/events/poll?after=0&timeoutMs=10",
            &tok,
            None,
        ))
        .await;
    assert_eq!(poll.status(), StatusCode::OK);
    let poll_json = response_json(poll).await;
    let pub_events = poll_json["events"].as_array().unwrap();
    assert!(!pub_events.is_empty());
    assert!(
        pub_events
            .iter()
            .all(|e| !e["topic"].as_str().unwrap().starts_with("outcome.")),
        "Public event poll must NEVER leak internal outcome.* events!"
    );
    assert!(
        pub_events
            .iter()
            .any(|e| e["topic"].as_str().unwrap().starts_with("goal.")),
        "Public event poll must project goal.* events"
    );
    // Meanwhile `events` table retains internal `outcome.*` audit records
    let internal_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM events WHERE topic LIKE 'outcome.%'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(internal_cnt > 0);

    // 4. FP-045: Materials Space — output file download, path traversal 403, materialize, direct upload, trash/restore, hard-delete rules!
    let outputs_dir = app.state.config.asset_root.join("outputs");
    tokio::fs::create_dir_all(&outputs_dir).await.unwrap();
    tokio::fs::write(outputs_dir.join("etl.csv"), b"col1,col2\n1,2\n")
        .await
        .unwrap();

    let good_out_id = new_uuid_v7();
    let bad_out_id = new_uuid_v7();
    let mut tx = app.pool.begin().await.unwrap();
    OutcomeRepo::insert_output_in_tx(
        &mut tx,
        &OutcomeOutput {
            id: good_out_id,
            outcome_id: oid_uuid,
            work_item_id: None,
            run_id: None,
            kind: OutcomeOutputKind::File,
            title: Some("ETL CSV".to_owned()),
            content: None,
            content_ref: Some("etl.csv".to_owned()),
            asset_sha256: None,
            file_meta: Some(json!({"fileName": "etl.csv", "mimeType": "text/csv"})),
            dedupe_key: None,
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    OutcomeRepo::insert_output_in_tx(
        &mut tx,
        &OutcomeOutput {
            id: bad_out_id,
            outcome_id: oid_uuid,
            work_item_id: None,
            run_id: None,
            kind: OutcomeOutputKind::File,
            title: Some("Traversal Attempt".to_owned()),
            content: None,
            content_ref: Some("../../etc/passwd".to_owned()),
            asset_sha256: None,
            file_meta: Some(json!({"fileName": "passwd", "mimeType": "text/plain"})),
            dedupe_key: None,
            created_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Path traversal blocked with 403
    let bad_dl = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/outputs/{bad_out_id}/file"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(bad_dl.status(), StatusCode::FORBIDDEN);

    // Valid output download + materialize into assets & library_entries
    let good_dl = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}/outputs/{good_out_id}/file"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(good_dl.status(), StatusCode::OK);
    let dl_bytes = to_bytes(good_dl.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(&dl_bytes[..], b"col1,col2\n1,2\n");

    let mat = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/outputs/{good_out_id}/materialize"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(mat.status(), StatusCode::OK);
    let mat_sha = response_json(mat).await["sha256"]
        .as_str()
        .unwrap()
        .to_owned();

    // Library list shows materialized deliverable with sys:sheet + sys:deliverable + sys:linked
    let lib_list = app
        .send(authed_req(
            Method::GET,
            "/api/v0/library/entries?scope=bot_sent&tag=sys:deliverable",
            &tok,
            None,
        ))
        .await;
    let lib_json = response_json(lib_list).await;
    assert_eq!(lib_json["items"].as_array().unwrap().len(), 1);
    let deliv_entry_id = lib_json["items"][0]["id"].as_str().unwrap().to_owned();

    // Attempting to delete non-direct-upload deliverable -> 409 library_delete_not_allowed
    let del_deliv = app
        .send(authed_req(
            Method::DELETE,
            &format!("/api/v0/library/entries/{deliv_entry_id}"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(del_deliv.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(del_deliv).await["error"]["code"],
        "library_delete_not_allowed"
    );

    // Direct upload -> tag update -> trash -> block tag edit while trashed -> permanent delete succeeds!
    let direct_up = app
        .send(authed_req(
            Method::POST,
            "/api/v0/library/files",
            &tok,
            Some(json!({
                "attachments": [{ "sha256": mat_sha, "fileName": "upload.csv", "mimeType": "text/csv" }],
                "tags": ["finance"],
                "linkOutcomeIds": [oid],
                "clientRequestId": "req-lib-upload-1"
            })),
        ))
        .await;
    assert_eq!(direct_up.status(), StatusCode::CREATED);
    let upload_eid = response_json(direct_up).await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Reject sys: prefix in custom tags
    let bad_tag = app
        .send(authed_req(
            Method::PATCH,
            &format!("/api/v0/library/entries/{upload_eid}"),
            &tok,
            Some(json!({ "tags": ["sys:doc"], "clientRequestId": "req-bad-tag-1" })),
        ))
        .await;
    assert_eq!(bad_tag.status(), StatusCode::BAD_REQUEST);

    // Trash -> pin blocked (409 library_entry_trashed) -> DELETE allowed for trashed direct_upload!
    let trash = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/library/entries/{upload_eid}/trash"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(trash.status(), StatusCode::OK);

    let pin_trashed = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/library/entries/{upload_eid}/pin"),
            &tok,
            Some(json!({ "pinned": true })),
        ))
        .await;
    assert_eq!(pin_trashed.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(pin_trashed).await["error"]["code"],
        "library_entry_trashed"
    );

    let hard_del = app
        .send(authed_req(
            Method::DELETE,
            &format!("/api/v0/library/entries/{upload_eid}"),
            &tok,
            None,
        ))
        .await;
    assert_eq!(hard_del.status(), StatusCode::OK);
    assert_eq!(response_json(hard_del).await["deleted"], true);

    // Preferences roundtrip
    let put_pref = app
        .send(authed_req(
            Method::PUT,
            "/api/v0/library/preferences",
            &tok,
            Some(json!({ "hiddenBotIds": [bot_id, bot_id] })),
        ))
        .await;
    assert_eq!(put_pref.status(), StatusCode::OK);
    assert_eq!(
        response_json(put_pref).await["hiddenBotIds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn spec006_round1_remediation_ownership_guards_missed_schedule_and_event_projection() {
    let app = TestApp::new_personal().await;
    let tok = seed_user_and_token(&app, "u-rem-owner", "remowner").await;
    let bot_id = seed_bot(&app, "u-rem-owner", "GuardBot").await;

    // Login a second user (`other_tok`) for P0-1 & P2-1 negative authorization tests
    let other_tok = seed_user_and_token(&app, "u-rem-other", "remother").await;

    // Create a standard Outcome, contract revision v1, and approve it (creates default work item)
    let create = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes",
            &tok,
            Some(json!({
                "kind": "standard",
                "title": "Remediation Verification Outcome",
                "botId": bot_id,
                "autoPlan": false,
                "clientRequestId": "rem-create-1"
            })),
        ))
        .await;
    assert_eq!(create.status(), StatusCode::CREATED);
    let oid = response_json(create).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let oid_uuid = Uuid::parse_str(&oid).unwrap();

    let rev = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions"),
            &tok,
            Some(json!({
                "contract": {
                    "title": "Contract v1",
                    "goalStatement": "Verify P0/P1/P2 fixes",
                    "criteria": [
                        { "ordinal": 1, "statement": "Evidence verified", "required": true, "verificationMethod": "human_review" }
                    ]
                },
                "clientRequestId": "rem-rev-1"
            })),
        ))
        .await;
    assert_eq!(rev.status(), StatusCode::CREATED);
    let rev_json = response_json(rev).await;
    let rev_id = Uuid::parse_str(rev_json["revision"]["id"].as_str().unwrap()).unwrap();
    let crit_id = rev_json["criteria"][0]["id"].as_str().unwrap().to_owned();

    // P2-1: Non-owner GET returns 404 outcome_not_found, while approve/acceptance/reviews return 403 outcome_acceptance_forbidden!
    let other_get = app
        .send(authed_req(
            Method::GET,
            &format!("/api/v0/outcomes/{oid}"),
            &other_tok,
            None,
        ))
        .await;
    assert_eq!(other_get.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response_json(other_get).await["error"]["code"],
        "outcome_not_found"
    );

    let other_approve = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
            &other_tok,
            Some(json!({
                "expectedRevision": 1,
                "confirmationText": "Unauthorized approval",
                "clientRequestId": "rem-other-approve-1"
            })),
        ))
        .await;
    assert_eq!(other_approve.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(other_approve).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    let other_accept = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/acceptance"),
            &other_tok,
            Some(json!({
                "decision": "approve",
                "expectedRevision": 1,
                "clientRequestId": "rem-other-accept-1"
            })),
        ))
        .await;
    assert_eq!(other_accept.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(other_accept).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    // Owner approves revision 1
    let approve = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/outcomes/{oid}/revisions/1/approve"),
            &tok,
            Some(json!({
                "expectedRevision": 1,
                "confirmationText": "SecretOwnerNoteShouldNotLeakToGoalEvent",
                "clientRequestId": "rem-approve-1"
            })),
        ))
        .await;
    assert_eq!(approve.status(), StatusCode::OK);
    let wi_id = response_json(approve).await["workItems"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // P0-1: Non-owner calling ReportOutcomeProgress, DeferWorkItem, ReviewTaskResult, SubmitPrereview MUST ALL be rejected!
    for (label, body) in [
        (
            "ReportOutcomeProgress",
            json!({
                "tool": "ReportOutcomeProgress",
                "outcome_id": oid,
                "work_item_id": wi_id,
                "progress": 50,
                "stage": "hijack"
            }),
        ),
        (
            "DeferWorkItem",
            json!({
                "tool": "DeferWorkItem",
                "outcome_id": oid,
                "work_item_id": wi_id,
                "resume_at": (Utc::now() + Duration::hours(1)).to_rfc3339()
            }),
        ),
        (
            "ReviewTaskResult",
            json!({
                "tool": "ReviewTaskResult",
                "outcome_id": oid,
                "work_item_id": wi_id,
                "verdict": "pass",
                "findings": []
            }),
        ),
        (
            "SubmitPrereview",
            json!({
                "tool": "SubmitPrereview",
                "outcome_id": oid,
                "report": {
                    "headline": "Hijack prereview",
                    "criteria": [{ "criterionId": crit_id, "verdict": "likely_pass" }]
                }
            }),
        ),
    ] {
        let resp = app
            .send(authed_req(
                Method::POST,
                "/api/v0/outcomes/tools",
                &other_tok,
                Some(body),
            ))
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "P0-1: non-owner calling {label} must be rejected"
        );
    }

    // P1-4: TurnAccessGuard enforced on real write tools (SavePlan, ReviewTaskResult, RequestOutcomeDecision)
    // 1. SavePlan during planner/triage -> 403 outcome_thread_tool_forbidden
    let bad_plan_mode = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "threadRole": "planner",
                "turnMode": "triage",
                "tool": "SavePlan",
                "outcome_id": oid,
                "contract_revision": 1,
                "tasks": []
            })),
        ))
        .await;
    assert_eq!(bad_plan_mode.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bad_plan_mode).await["error"]["code"],
        "outcome_thread_tool_forbidden"
    );

    // 2. ReviewTaskResult during planner/contract_plan -> 403 outcome_thread_tool_forbidden
    let bad_review_role = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "threadRole": "planner",
                "turnMode": "contract_plan",
                "tool": "ReviewTaskResult",
                "outcome_id": oid,
                "work_item_id": wi_id,
                "verdict": "pass"
            })),
        ))
        .await;
    assert_eq!(bad_review_role.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bad_review_role).await["error"]["code"],
        "outcome_thread_tool_forbidden"
    );

    // 3. Seed a real DB `triage` turn and pass `turnId` -> SavePlan MUST be rejected via DB lookup!
    let mut tx = app.pool.begin().await.unwrap();
    let planner_th = OutcomeRepo::get_or_create_thread_in_tx(
        &mut tx,
        oid_uuid,
        botseat_core::enums::OutcomeThreadRole::Planner,
        Some(bot_id),
    )
    .await
    .unwrap();
    let triage_turn = OutcomeRepo::append_turn_in_tx(
        &mut tx,
        planner_th.id,
        None,
        Some("rem-triage-turn"),
        "triage",
        "running",
        &json!({}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let bad_by_turn_id = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "turnId": triage_turn.id,
                "tool": "SavePlan",
                "outcome_id": oid,
                "contract_revision": 1,
                "tasks": []
            })),
        ))
        .await;
    assert_eq!(bad_by_turn_id.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(bad_by_turn_id).await["error"]["code"],
        "outcome_thread_tool_forbidden"
    );

    // 4. Positive: SavePlan with planner/contract_plan succeeds
    let ok_plan = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "threadRole": "planner",
                "turnMode": "contract_plan",
                "tool": "SavePlan",
                "outcome_id": oid,
                "contract_revision": 1,
                "tasks": [
                    {
                        "key": "task_1",
                        "title": "Default delivery",
                        "kind": "deliverable",
                        "executorType": "agent",
                        "botId": bot_id,
                        "dependsOn": [],
                        "criterionOrdinals": [1]
                    },
                    {
                        "key": "extra_task",
                        "title": "Extra queued task",
                        "kind": "deliverable",
                        "executorType": "agent",
                        "botId": bot_id,
                        "dependsOn": [],
                        "criterionOrdinals": [1]
                    }
                ]
            })),
        ))
        .await;
    assert_eq!(ok_plan.status(), StatusCode::OK);
    let queued_wi_id = OutcomeRepo::new(app.pool.clone())
        .list_work_items_for_outcome(oid_uuid, Some("queued"), Some("agent"))
        .await
        .unwrap()[0]
        .id
        .to_string();

    // P1-1: DeferWorkItem state & executor guard -> rejects completed, cancelled, and human items with 409 schedule_not_editable!
    let now = Utc::now();
    let completed_wi_id = new_uuid_v7();
    let cancelled_wi_id = new_uuid_v7();
    let human_wi_id = new_uuid_v7();
    let repo = OutcomeRepo::new(app.pool.clone());
    for (id, ord, key, exec_ty, st) in [
        (
            completed_wi_id,
            10,
            "done_wi",
            botseat_core::enums::WorkItemExecutorType::Agent,
            "completed",
        ),
        (
            cancelled_wi_id,
            11,
            "cancel_wi",
            botseat_core::enums::WorkItemExecutorType::Agent,
            "cancelled",
        ),
        (
            human_wi_id,
            12,
            "human_wi",
            botseat_core::enums::WorkItemExecutorType::Human,
            "ready",
        ),
    ] {
        repo.insert_work_item(&botseat_core::models::OutcomeWorkItem {
            id,
            outcome_id: oid_uuid,
            contract_revision_id: rev_id,
            ordinal: ord,
            plan_key: key.to_owned(),
            bot_id: if exec_ty == botseat_core::enums::WorkItemExecutorType::Agent {
                Some(bot_id)
            } else {
                None
            },
            executor_type: exec_ty,
            kind: "deliverable".to_owned(),
            title: key.to_owned(),
            instructions: None,
            status: st.to_owned(),
            status_reason: None,
            progress: 0,
            retry_count: 0,
            depends_on: json!([]),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: None,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    }

    for (label, bad_wid) in [
        ("completed", completed_wi_id),
        ("cancelled", cancelled_wi_id),
        ("human", human_wi_id),
    ] {
        let resp = app
            .send(authed_req(
                Method::POST,
                "/api/v0/outcomes/tools",
                &tok,
                Some(json!({
                    "tool": "DeferWorkItem",
                    "outcome_id": oid,
                    "work_item_id": bad_wid,
                    "resume_at": (Utc::now() + Duration::hours(1)).to_rfc3339()
                })),
            ))
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::CONFLICT,
            "P1-1: DeferWorkItem must reject {label} work item with 409"
        );
        assert_eq!(
            response_json(resp).await["error"]["code"],
            "schedule_not_editable"
        );
    }

    // DeferWorkItem on queued Agent work item succeeds
    let defer_ok = app
        .send(authed_req(
            Method::POST,
            "/api/v0/outcomes/tools",
            &tok,
            Some(json!({
                "tool": "DeferWorkItem",
                "outcome_id": oid,
                "work_item_id": queued_wi_id,
                "resume_at": (Utc::now() + Duration::hours(1)).to_rfc3339(),
                "resume_note": "Wait for API window"
            })),
        ))
        .await;
    assert_eq!(defer_ok.status(), StatusCode::OK);

    // P1-2: `missed_schedule` resolution via HTTP: `run_now` clears `scheduled_at` & sets `missed_schedule_approved`,
    // while `wait_for_reschedule` parks in `queued`/`awaiting_reschedule` (NEVER cancelled!) and recovers on schedule PUT!
    let missed_wi_run_now = new_uuid_v7();
    let missed_wi_resched = new_uuid_v7();
    for (id, ord, key) in [
        (missed_wi_run_now, 20, "missed_run_now"),
        (missed_wi_resched, 21, "missed_wait_resched"),
    ] {
        repo.insert_work_item(&botseat_core::models::OutcomeWorkItem {
            id,
            outcome_id: oid_uuid,
            contract_revision_id: rev_id,
            ordinal: ord,
            plan_key: key.to_owned(),
            bot_id: Some(bot_id),
            executor_type: botseat_core::enums::WorkItemExecutorType::Agent,
            kind: "action".to_owned(),
            title: key.to_owned(),
            instructions: None,
            status: "waiting_decision".to_owned(),
            status_reason: Some("missed_schedule".to_owned()),
            progress: 0,
            retry_count: 0,
            depends_on: json!([]),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: Some(now - Duration::hours(2)),
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    }

    let dec_run_now = new_uuid_v7();
    let dec_resched = new_uuid_v7();
    let missed_opts = json!([
        { "optionId": "run_now", "label": "Run now", "resolutionEffect": "plan_only" },
        { "optionId": "wait_for_reschedule", "label": "Wait for reschedule", "resolutionEffect": "plan_only" }
    ]);
    let mut tx = app.pool.begin().await.unwrap();
    for (did, wid) in [
        (dec_run_now, missed_wi_run_now),
        (dec_resched, missed_wi_resched),
    ] {
        OutcomeRepo::insert_decision_if_absent_in_tx(
            &mut tx,
            &botseat_core::models::OutcomeDecision {
                id: did,
                outcome_id: oid_uuid,
                contract_revision_id: rev_id,
                run_id: None,
                work_item_id: Some(wid),
                idempotency_key: Some(format!("missed-test:{wid}")),
                status: botseat_core::enums::DecisionStatus::Open,
                reason_code: "missed_schedule".to_owned(),
                completed_summary: Some("Missed window".to_owned()),
                problem_summary: Some("Past grace".to_owned()),
                next_step_summary: None,
                recommendation: Some("wait_for_reschedule".to_owned()),
                options: missed_opts.clone(),
                resolution: None,
                resolved_by: None,
                resolved_at: None,
                expires_at: Some(now + Duration::hours(24)),
                created_at: now,
            },
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    // Non-owner trying to resolve decision -> 403 outcome_acceptance_forbidden (`P2-1`)
    let other_res = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/decisions/{dec_run_now}/resolve"),
            &other_tok,
            Some(json!({
                "optionId": "run_now",
                "expectedContractRevision": 1,
                "clientRequestId": "rem-other-dec-1"
            })),
        ))
        .await;
    assert_eq!(other_res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(other_res).await["error"]["code"],
        "outcome_acceptance_forbidden"
    );

    // Resolve `run_now` -> `scheduled_at` cleared, `status = queued`, `status_reason = missed_schedule_approved`
    let r_run_now = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/decisions/{dec_run_now}/resolve"),
            &tok,
            Some(json!({
                "optionId": "run_now",
                "expectedContractRevision": 1,
                "clientRequestId": "rem-run-now-1"
            })),
        ))
        .await;
    assert_eq!(r_run_now.status(), StatusCode::OK);
    let wi_rn = repo
        .get_work_item(missed_wi_run_now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wi_rn.status, "queued");
    assert!(wi_rn.scheduled_at.is_none());
    assert_eq!(
        wi_rn.status_reason.as_deref(),
        Some("missed_schedule_approved")
    );

    // Resolve `wait_for_reschedule` -> MUST stay `queued` with `awaiting_reschedule` (NOT `cancelled`!)
    let r_wait = app
        .send(authed_req(
            Method::POST,
            &format!("/api/v0/decisions/{dec_resched}/resolve"),
            &tok,
            Some(json!({
                "optionId": "wait_for_reschedule",
                "expectedContractRevision": 1,
                "clientRequestId": "rem-wait-resched-1"
            })),
        ))
        .await;
    assert_eq!(r_wait.status(), StatusCode::OK);
    let wi_wait = repo
        .get_work_item(missed_wi_resched)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wi_wait.status, "queued");
    assert_eq!(
        wi_wait.status_reason.as_deref(),
        Some("awaiting_reschedule")
    );

    // Owner updates schedule via PUT -> clears `awaiting_reschedule` and enqueues dispatch!
    let resched_put = app
        .send(authed_req(
            Method::PUT,
            &format!("/api/v0/outcomes/{oid}/work-items/{missed_wi_resched}/schedule"),
            &tok,
            Some(json!({
                "scheduledAt": (Utc::now() - Duration::seconds(5)).to_rfc3339(),
                "clientRequestId": "rem-resched-put-1"
            })),
        ))
        .await;
    assert_eq!(resched_put.status(), StatusCode::OK);
    let wi_resched_after = repo
        .get_work_item(missed_wi_resched)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wi_resched_after.status, "queued");
    assert!(wi_resched_after.status_reason.is_none());

    // P2-7: Verify public `goal.*` events in `/api/v0/events/poll` do NOT leak non-allowlisted internal fields
    let poll = app
        .send(authed_req(
            Method::GET,
            "/api/v0/events/poll?after=0&timeoutMs=10",
            &tok,
            None,
        ))
        .await;
    assert_eq!(poll.status(), StatusCode::OK);
    let poll_json = response_json(poll).await;
    let pub_events = poll_json["events"].as_array().unwrap();
    assert!(!pub_events.is_empty());
    for ev in pub_events {
        assert!(!ev["topic"].as_str().unwrap().starts_with("outcome."));
        let payload_str = ev["payload"].to_string();
        assert!(
            !payload_str.contains("SecretOwnerNoteShouldNotLeakToGoalEvent"),
            "P2-7: public goal.* event must not leak raw internal confirmationText!"
        );
        assert!(ev["payload"].get("confirmationText").is_none());
        assert!(ev["payload"].get("privateNote").is_none());
    }
}
