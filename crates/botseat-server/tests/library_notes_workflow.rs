//! Spec 019.1 PG17 integration tests for Library Notes:
//! - `GET /api/v0/library/entries/{eid}` returns full Markdown `noteContent` and `syncToMemory`
//! - `PATCH /api/v0/outcomes/{id}` synchronizes note title, Markdown body, snippet, and custom tags
//! - `POST /api/v0/library/entries/{eid}/mention-bot` delivers note context + prompt to target bot DM
//! - `POST /api/v0/library/entries/{eid}/todos` generates linked child to-dos (direct, AI, fallback,
//!   dryRun) while keeping the source note completely intact (`kind = note`, `status = active`)
//! - Bidirectional association between Library notes and Goals (`links` + `outcomeId` query)

mod common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, User};
use botseat_db::{IdentityRepo, Spec005BotRepo, hash_password_argon2id};
use botseat_server::outcome::brief::{BriefInference, OutcomeBriefService};
use chrono::{Duration, Utc};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use uuid::Uuid;

struct MockTodoInference;

#[async_trait::async_trait]
impl BriefInference for MockTodoInference {
    async fn infer(
        &self,
        _owner: &str,
        _bot: Option<Uuid>,
        _inst: &str,
        source: &str,
    ) -> Option<String> {
        let parsed: Value = serde_json::from_str(source).ok()?;
        let title = parsed["title"].as_str().unwrap_or("Note");
        Some(
            json!({
                "todos": [
                    {
                        "title": format!("Follow up on {title}"),
                        "description": "Extracted by mock AI inference",
                        "urgency": "high"
                    },
                    {
                        "title": "Share architecture summary with team",
                        "description": "Send recap before Friday",
                        "urgency": "normal"
                    }
                ]
            })
            .to_string(),
        )
    }
}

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

async fn seed_bot_with_dm(
    app: &TestApp,
    owner_user_id: &str,
    name: &str,
    status: BotStatus,
) -> (Uuid, Uuid) {
    let bot_id = new_uuid_v7();
    let now = Utc::now();
    let bot = Bot {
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
        status,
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
        archived_at: if status == BotStatus::Archived {
            Some(now)
        } else {
            None
        },
    };
    let (_, dm) = Spec005BotRepo::new(app.pool.clone())
        .create_bot_with_dm(&bot)
        .await
        .expect("create bot with dm");
    (bot_id, dm)
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let req = match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.send(req).await;
    let status = resp.status();
    (status, response_json(resp).await)
}

#[tokio::test]
async fn spec019_1_library_notes_markdown_mention_todos_and_goal_links() {
    let mut app = TestApp::new_personal().await;

    let user_id = "u-019-1-notes";
    let tok = seed_user_and_token(&app, user_id, "notes_owner").await;
    let (active_bot_id, dm_channel_id) =
        seed_bot_with_dm(&app, user_id, "PlannerBot", BotStatus::Active).await;
    let (archived_bot_id, _) = seed_bot_with_dm(&app, user_id, "OldBot", BotStatus::Archived).await;

    // 1. Create a Markdown note longer than 240 chars so we verify full noteContent hydration.
    let long_markdown = format!(
        "# Q4 Launch Notes\n\n- [ ] Finalize pricing table\n- [ ] Notify beta users\n- [x] Ship staging build\n\n{}",
        "Detailed context paragraph about rollout milestones and metrics. ".repeat(8)
    );
    let (status, created_note) = call(
        &app,
        Method::POST,
        "/api/v0/outcomes",
        &tok,
        Some(json!({
            "kind": "note",
            "title": "Q4 Launch Notes",
            "description": long_markdown,
            "tags": ["launch", "q4"],
            "syncToMemory": true,
            "clientRequestId": "req-019-1-create-note"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create note: {created_note}");
    let note_outcome_id = created_note["id"].as_str().unwrap().to_owned();

    // Locate the synced library entry
    let (status, list_resp) = call(
        &app,
        Method::GET,
        "/api/v0/library/entries?scope=notes",
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let note_entry_id = list_resp["items"][0]["id"].as_str().unwrap().to_owned();

    // 2. Fetch hydrated single note detail with full Markdown noteContent & syncToMemory
    let (status, detail) = call(
        &app,
        Method::GET,
        &format!("/api/v0/library/entries/{note_entry_id}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get detail: {detail}");
    assert_eq!(detail["title"], "Q4 Launch Notes");
    assert_eq!(detail["noteContent"], long_markdown);
    assert_eq!(detail["syncToMemory"], true);
    assert_eq!(detail["outcomeId"], note_outcome_id);
    assert_eq!(detail["outcomeRevision"], 1);

    // 3. Edit note Markdown body, title, and tags via PATCH /api/v0/outcomes/{id}
    let updated_markdown =
        "# Q4 Launch Plan (Revised)\n\n- [ ] Review legal terms\n- [ ] Publish changelog\n";
    let (status, patched) = call(
        &app,
        Method::PATCH,
        &format!("/api/v0/outcomes/{note_outcome_id}"),
        &tok,
        Some(json!({
            "title": "Q4 Launch Plan Revised",
            "description": updated_markdown,
            "tags": ["launch", "revised"],
            "syncToMemory": false,
            "expectedRevision": 1,
            "clientRequestId": "req-019-1-patch-note"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch note: {patched}");

    let (status, detail_after) = call(
        &app,
        Method::GET,
        &format!("/api/v0/library/entries/{note_entry_id}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail_after["title"], "Q4 Launch Plan Revised");
    assert_eq!(detail_after["noteContent"], updated_markdown);
    assert_eq!(detail_after["syncToMemory"], false);
    assert_eq!(detail_after["outcomeRevision"], 2);
    let tags: Vec<&str> = detail_after["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        tags.contains(&"launch") && tags.contains(&"revised"),
        "tags={tags:?}"
    );

    // 4. @ Mention active bot -> message lands in target bot DM with metadata; archived bot rejected
    let (status, mention_ok) = call(
        &app,
        Method::POST,
        &format!("/api/v0/library/entries/{note_entry_id}/mention-bot"),
        &tok,
        Some(json!({
            "targetBotId": active_bot_id,
            "prompt": "Summarize launch risks from this note",
            "selectedText": "- [ ] Review legal terms"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mention bot: {mention_ok}");
    assert_eq!(mention_ok["ok"], true);
    assert_eq!(mention_ok["channelId"], dm_channel_id.to_string());
    assert_eq!(mention_ok["botName"], "PlannerBot");

    let msg_id = Uuid::parse_str(mention_ok["messageId"].as_str().unwrap()).unwrap();
    let msg_row = sqlx::query_as::<_, (String, Value)>(
        "SELECT content, metadata FROM channel_messages WHERE id = $1 AND channel_id = $2",
    )
    .bind(msg_id)
    .bind(dm_channel_id)
    .fetch_one(&app.pool)
    .await
    .expect("message persisted in bot DM");
    assert!(msg_row.0.contains("Summarize launch risks from this note"));
    assert!(msg_row.0.contains("Q4 Launch Plan Revised"));
    assert!(msg_row.0.contains("Review legal terms"));
    assert_eq!(msg_row.1["mentionSource"], "library_note");
    assert_eq!(msg_row.1["sourceLibraryEntryId"], note_entry_id);
    assert_eq!(msg_row.1["sourceNoteId"], note_outcome_id);

    let (status, mention_archived) = call(
        &app,
        Method::POST,
        &format!("/api/v0/library/entries/{note_entry_id}/mention-bot"),
        &tok,
        Some(json!({ "targetBotId": archived_bot_id, "prompt": "Hello" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "archived bot rejected: {mention_archived}"
    );

    // 5. One-click direct to-do generation keeps source note intact and creates linked child to-dos
    let (status, direct_todos) = call(
        &app,
        Method::POST,
        &format!("/api/v0/library/entries/{note_entry_id}/todos"),
        &tok,
        Some(json!({
            "mode": "direct",
            "items": [
                { "title": "Review legal terms", "urgency": "high" },
                { "title": "Publish changelog", "description": "Post in release channel" }
            ],
            "clientRequestId": "req-019-1-direct-todos"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "direct todos: {direct_todos}");
    assert_eq!(direct_todos["extractionSource"], "direct");
    assert_eq!(direct_todos["created"].as_array().unwrap().len(), 2);
    assert_eq!(direct_todos["created"][0]["kind"], "todo");
    assert_eq!(direct_todos["created"][0]["status"], "open");
    assert_eq!(
        direct_todos["created"][0]["parentOutcomeId"],
        note_outcome_id
    );
    assert_eq!(direct_todos["entry"]["noteChildSummary"]["outcomeCount"], 2);
    assert_eq!(direct_todos["entry"]["noteContent"], updated_markdown);
    assert_eq!(direct_todos["entry"]["syncToMemory"], false);

    // Verify source note is completely intact
    let (status, note_check) = call(
        &app,
        Method::GET,
        &format!("/api/v0/outcomes/{note_outcome_id}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(note_check["kind"], "note");
    assert_eq!(note_check["status"], "active");

    // 6. AI to-do extraction fallback (no model configured -> heuristic checkbox extraction + dryRun)
    let (status, fallback_dry) = call(
        &app,
        Method::POST,
        &format!("/api/v0/library/entries/{note_entry_id}/todos"),
        &tok,
        Some(json!({ "mode": "ai", "dryRun": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ai fallback dryRun: {fallback_dry}");
    assert_eq!(fallback_dry["extractionSource"], "heuristic_fallback");
    assert_eq!(fallback_dry["created"].as_array().unwrap().len(), 0);
    assert_eq!(fallback_dry["drafts"].as_array().unwrap().len(), 2);
    assert_eq!(fallback_dry["drafts"][0]["title"], "Review legal terms");

    // 7. AI to-do extraction with BriefInference mounted (dryRun=false creates child to-dos)
    app.state.outcome_briefs = Arc::new(OutcomeBriefService::new(Arc::new(MockTodoInference)));
    let (status, ai_created) = call(
        &app,
        Method::POST,
        &format!("/api/v0/library/entries/{note_entry_id}/todos"),
        &tok,
        Some(json!({
            "mode": "ai",
            "botId": active_bot_id,
            "dryRun": false,
            "clientRequestId": "req-019-1-ai-todos"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "ai todos: {ai_created}");
    assert_eq!(ai_created["extractionSource"], "ai");
    assert_eq!(ai_created["created"].as_array().unwrap().len(), 2);
    assert_eq!(
        ai_created["created"][0]["title"],
        "Follow up on Q4 Launch Plan Revised"
    );
    assert_eq!(ai_created["entry"]["noteChildSummary"]["outcomeCount"], 4);

    // 8. Bidirectional Goal association
    let (status, goal) = call(
        &app,
        Method::POST,
        "/api/v0/outcomes",
        &tok,
        Some(json!({
            "kind": "standard",
            "title": "Ship Q4 Release",
            "botId": active_bot_id,
            "autoPlan": false,
            "clientRequestId": "req-019-1-goal"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create goal: {goal}");
    let goal_id = goal["id"].as_str().unwrap().to_owned();

    let (status, linked_entry) = call(
        &app,
        Method::POST,
        &format!("/api/v0/library/entries/{note_entry_id}/links"),
        &tok,
        Some(json!({ "outcomeId": goal_id })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "link goal: {linked_entry}");
    assert!(
        linked_entry["linkedOutcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["id"] == goal_id && l["relation"] == "manual" && l["removable"] == true)
    );
    assert_eq!(linked_entry["noteContent"], updated_markdown);
    assert_eq!(linked_entry["syncToMemory"], false);

    // Reverse lookup from Goal side returns the linked Library note
    let (status, goal_notes) = call(
        &app,
        Method::GET,
        &format!("/api/v0/library/entries?outcomeId={goal_id}&scope=notes"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(goal_notes["items"].as_array().unwrap().len(), 1);
    assert_eq!(goal_notes["items"][0]["id"], note_entry_id);

    // Remove manual link
    let (status, unlinked) = call(
        &app,
        Method::DELETE,
        &format!("/api/v0/library/entries/{note_entry_id}/links/{goal_id}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unlinked["removed"], true);
    assert_eq!(unlinked["entry"]["noteContent"], updated_markdown);
    assert_eq!(unlinked["entry"]["syncToMemory"], false);

    let (status, goal_notes_after) = call(
        &app,
        Method::GET,
        &format!("/api/v0/library/entries?outcomeId={goal_id}&scope=notes"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(goal_notes_after["items"].as_array().unwrap().len(), 0);

    // 7. Converting a note retires its Library note projection and sets syncToMemory to null
    let (status, converted) = call(
        &app,
        Method::POST,
        &format!("/api/v0/outcomes/{note_outcome_id}/convert"),
        &tok,
        Some(json!({
            "targetKind": "todo",
            "expectedRevision": 2,
            "clientRequestId": "convert-note-to-todo-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "convert failed: {converted}");

    let (status, converted_detail) = call(
        &app,
        Method::GET,
        &format!("/api/v0/library/entries/{note_entry_id}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        converted_detail["trashedAt"].is_string(),
        "converting a note must retire its library_entries projection: {converted_detail}"
    );
    assert!(
        converted_detail["syncToMemory"].is_null(),
        "non-note outcome must report syncToMemory = null: {converted_detail}"
    );

    // Editing a converted outcome without syncToMemory succeeds and keeps legacy library card title synced
    let (status, patched_legacy) = call(
        &app,
        Method::PATCH,
        &format!("/api/v0/outcomes/{note_outcome_id}"),
        &tok,
        Some(json!({
            "title": "已转待办的旧笔记",
            "description": "更新后的正文",
            "expectedRevision": 3,
            "clientRequestId": "patch-converted-legacy-1"
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "legacy patch failed: {patched_legacy}"
    );
    let (status, legacy_after) = call(
        &app,
        Method::GET,
        &format!("/api/v0/library/entries/{note_entry_id}"),
        &tok,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(legacy_after["title"], "已转待办的旧笔记");
}
