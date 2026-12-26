//! Real PG17 E2E integration tests for Spec 005.1 Stage 6 (Shared Bot Role-Template Card):
//! - `CreateBotShareJson` -> `GET /bot-template/recipe` -> idempotent `POST /bot-template` (`action: "import"`, `clientId`)
//! - `draft` -> `publish` (superseding prior published version) -> `import` -> `unpublish` (blocking subsequent imports)
//! - Single-owner exclusivity & enterprise space sanitization (strips all 25 forbidden fields, empty `inference_config`, no public `shareUrl`)

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_db::{Spec005ChatRepo, Spec005MemoryRepo, Spec005SkillRepo};
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app_no_auth() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn internal_tool_req(body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn shared_template_idempotent_import_and_publish_unpublish_lifecycle() {
    let app = personal_app_no_auth().await;

    // 1. Create source bot
    let created = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Source Architect", "description": "Designs systems" }),
        ))
        .await,
    )
    .await;
    let source_bot_id = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(created["dmChannelId"].as_str().unwrap()).unwrap();

    // 2. Post shared template card via CreateBotShareJson (no explicit cardState -> default published)
    let share_resp = app
        .send(internal_tool_req(json!({
            "toolName": "CreateBotShareJson",
            "botId": source_bot_id,
            "channelId": dm_id,
            "arguments": {
                "recipe": {
                    "profile": {
                        "name": "Release Captain",
                        "description": "Coordinates weekly release checklists and changelogs.",
                        "avatarColor": "#3b82f6",
                        "avatarShape": "classic"
                    },
                    "memory": [
                        { "kind": "profile", "content": "Always double-check semver tags." },
                        { "kind": "note", "content": "Private scratchpad filtered out." }
                    ],
                    "skills": [
                        {
                            "name": "changelog-writer",
                            "description": "Drafts concise release notes",
                            "content": "Summarize merged PRs by impact."
                        }
                    ],
                    "routines": [
                        {
                            "slug": "friday-release",
                            "name": "Friday Release Prep",
                            "description": "Check open blockers before tagging.",
                            "content": "Review release milestone and post readiness report."
                        }
                    ],
                    "plugins": [
                        {
                            "pluginId": "github",
                            "name": "GitHub",
                            "description": "PR and release automation"
                        }
                    ],
                    "visibility": "team"
                }
            }
        })))
        .await;
    assert_eq!(share_resp.status(), StatusCode::OK);
    let share_body = response_json(share_resp).await;
    let first_msg_id = share_body["message"]["id"].as_str().unwrap().to_owned();

    // 3. GET recipe returns sanitized, validated recipe
    let recipe_resp = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v0/channel-messages/{first_msg_id}/bot-template/recipe"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(recipe_resp.status(), StatusCode::OK);
    let recipe_body = response_json(recipe_resp).await;
    assert_eq!(recipe_body["recipe"]["profile"]["name"], "Release Captain");
    assert_eq!(recipe_body["recipe"]["memory"].as_array().unwrap().len(), 1);
    assert_eq!(recipe_body["recipe"]["skills"].as_array().unwrap().len(), 1);
    assert_eq!(
        recipe_body["recipe"]["plugins"].as_array().unwrap().len(),
        1
    );

    // 4. Idempotent import with clientId creates a brand-new independent bot once
    let import_id = "import-id-0001-abcdef";
    let import_1 = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{first_msg_id}/bot-template"),
            json!({ "action": "import", "clientId": import_id }),
        ))
        .await;
    assert_eq!(import_1.status(), StatusCode::CREATED);
    let imp1_body = response_json(import_1).await;
    assert_eq!(imp1_body["accepted"], true);
    let imported_bot_id = Uuid::parse_str(imp1_body["botId"].as_str().unwrap()).unwrap();
    assert_ne!(imported_bot_id, source_bot_id);
    assert_eq!(imp1_body["bot"]["name"], "Release Captain");
    assert_eq!(imp1_body["bot"]["owner_user_id"], "local-owner");
    let db_owner: String = sqlx::query_scalar("SELECT owner_user_id FROM bots WHERE id = $1")
        .bind(imported_bot_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(db_owner, "local-owner");

    // Verify seeded memory and skills belong to the newly imported bot
    let mem_repo = Spec005MemoryRepo::new(app.pool.clone());
    let imported_mems = mem_repo
        .list_bot_memories(imported_bot_id, false, 50, 0)
        .await
        .unwrap();
    assert_eq!(imported_mems.len(), 1);
    assert_eq!(imported_mems[0].fact, "Always double-check semver tags.");

    let skill_repo = Spec005SkillRepo::new(app.pool.clone());
    let imported_skills = skill_repo.list_skills(Some(imported_bot_id)).await.unwrap();
    assert!(
        imported_skills
            .iter()
            .any(|s| s.bot_id == Some(imported_bot_id) && s.name == "changelog-writer")
    );

    // Repeat with identical clientId -> returns exact same botId without creating another bot
    let import_2 = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{first_msg_id}/bot-template"),
            json!({ "action": "import", "clientId": import_id }),
        ))
        .await;
    assert_eq!(import_2.status(), StatusCode::CREATED);
    let imp2_body = response_json(import_2).await;
    assert_eq!(imp2_body["botId"], imp1_body["botId"]);

    let bots_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bots")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(bots_count, 2, "idempotent retry must not create a 3rd bot");

    // 5. Stage a draft v2 card (OutcomeGo template.recipe shape) on the same bot
    let chat_repo = Spec005ChatRepo::new(app.pool.clone());
    let (draft_msg, _) = chat_repo
        .append_agent_message(
            dm_id,
            Some(source_bot_id),
            None,
            "Shared Release Captain · version 2",
            None,
            json!({
                "type": "bot-template",
                "cardState": "draft",
                "template": {
                    "version": 2,
                    "digest": "sha256-v2",
                    "recipe": {
                        "profile": {
                            "name": "Release Captain v2",
                            "description": "Upgraded checklist workflow."
                        },
                        "memory": [],
                        "skills": [],
                        "routines": [],
                        "plugins": [],
                        "visibility": "team"
                    }
                }
            }),
        )
        .await
        .unwrap();
    let draft_msg_id = draft_msg.id;

    // Draft blocks import with 409 template_unavailable
    let blocked_import = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{draft_msg_id}/bot-template"),
            json!({ "action": "import", "clientId": "import-id-draft-001" }),
        ))
        .await;
    assert_eq!(blocked_import.status(), StatusCode::CONFLICT);
    let blocked_body = response_json(blocked_import).await;
    assert_eq!(blocked_body["error"]["code"], "template_unavailable");

    // Publish draft v2 -> succeeds AND supersedes v1 to unpublished
    let pub_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{draft_msg_id}/bot-template"),
            json!({ "action": "publish" }),
        ))
        .await;
    assert_eq!(pub_resp.status(), StatusCode::OK);
    let pub_body = response_json(pub_resp).await;
    assert_eq!(pub_body["accepted"], true);
    assert_eq!(pub_body["message"]["metadata"]["cardState"], "published");

    // Verify v1 was superseded to unpublished
    let v1_after = chat_repo
        .get_message(Uuid::parse_str(&first_msg_id).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v1_after.metadata["cardState"], "unpublished");

    // Now v2 can be imported
    let imp_v2 = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{draft_msg_id}/bot-template"),
            json!({ "action": "import", "clientId": "import-id-v2-00001" }),
        ))
        .await;
    assert_eq!(imp_v2.status(), StatusCode::CREATED);
    let imp_v2_body = response_json(imp_v2).await;
    assert_eq!(imp_v2_body["bot"]["name"], "Release Captain v2");

    // 6. Unpublish v2 -> transitions to unpublished and blocks future imports
    let unpub_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{draft_msg_id}/bot-template"),
            json!({ "action": "unpublish" }),
        ))
        .await;
    assert_eq!(unpub_resp.status(), StatusCode::OK);
    let unpub_body = response_json(unpub_resp).await;
    assert_eq!(
        unpub_body["message"]["metadata"]["cardState"],
        "unpublished"
    );

    let blocked_after_unpub = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{draft_msg_id}/bot-template"),
            json!({ "action": "import", "clientId": "import-id-after-unpub" }),
        ))
        .await;
    assert_eq!(blocked_after_unpub.status(), StatusCode::CONFLICT);
    let unpub_err = response_json(blocked_after_unpub).await;
    assert_eq!(unpub_err["error"]["code"], "template_unavailable");

    // Invalid action returns 409 template_unavailable
    let bad_action = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{draft_msg_id}/bot-template"),
            json!({ "action": "delete" }),
        ))
        .await;
    assert_eq!(bad_action.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn enterprise_space_template_card_sanitizes_model_fields_and_blocks_public_share_url() {
    let ent_app = TestApp::new_enterprise("ent-tpl-test", None).await;
    let token = "ent-tpl-token-123456";
    let token_hash = botseat_core::sha256_hex(token.as_bytes());
    sqlx::query(
        "INSERT INTO users (id, username, account_source) VALUES ('emp-tpl-1', 'emptpl1', 'hub_shadow')",
    )
    .execute(&ent_app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, user_id, token_hash, source, expires_at) VALUES ('sess-tpl-1', 'emp-tpl-1', $1, 'hub_shadow', now() + interval '1 day')",
    )
    .bind(&token_hash)
    .execute(&ent_app.pool)
    .await
    .unwrap();

    // Create enterprise bot
    let bot_resp = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/bots")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(json!({ "name": "Ent Source Bot" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(bot_resp.status(), StatusCode::CREATED);
    let bot_json = response_json(bot_resp).await;
    let bot_id = Uuid::parse_str(bot_json["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_json["dmChannelId"].as_str().unwrap()).unwrap();

    // Seed draft template message containing forbidden enterprise fields (model, apiKey, targetComputerId)
    let chat_repo = Spec005ChatRepo::new(ent_app.pool.clone());
    let (msg, _) = chat_repo
        .append_agent_message(
            dm_id,
            Some(bot_id),
            None,
            "Shared Enterprise Role Template",
            None,
            json!({
                "type": "bot-template",
                "cardState": "draft",
                "botTemplateRecipe": {
                    "profile": {
                        "name": "Compliance Reviewer",
                        "description": "Audits policy docs.",
                        "model": "claude-opus-secret",
                        "apiKey": "sk-forbidden"
                    },
                    "targetComputerId": "comp-123",
                    "memory": [{ "kind": "profile", "content": "Follow enterprise policy." }],
                    "skills": [],
                    "routines": [],
                    "plugins": [],
                    "visibility": "public"
                }
            }),
        )
        .await
        .unwrap();

    // GET recipe strips all forbidden fields
    let recipe_resp = ent_app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v0/channel-messages/{}/bot-template/recipe",
                    msg.id
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(recipe_resp.status(), StatusCode::OK);
    let recipe_text = serde_json::to_string(&response_json(recipe_resp).await).unwrap();
    assert!(!recipe_text.contains("claude-opus-secret"));
    assert!(!recipe_text.contains("sk-forbidden"));
    assert!(!recipe_text.contains("comp-123"));

    // Publish in enterprise space never mints external shareUrl
    let pub_resp = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/channel-messages/{}/bot-template", msg.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(json!({ "action": "publish" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(pub_resp.status(), StatusCode::OK);
    let pub_body = response_json(pub_resp).await;
    assert_eq!(pub_body["message"]["metadata"]["cardState"], "published");
    assert!(pub_body["message"]["metadata"]["shareUrl"].is_null());
    let pub_text = serde_json::to_string(&pub_body).unwrap();
    assert!(!pub_text.contains("claude-opus-secret"));
    assert!(!pub_text.contains("sk-forbidden"));
    assert!(!pub_text.contains("comp-123"));

    // Import creates an independent enterprise bot owned by emp-tpl-1 with zero model fields
    // and returns sanitized message metadata
    let imp_resp = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/channel-messages/{}/bot-template", msg.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(
                    json!({ "action": "import", "clientId": "ent-import-id-0001" }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(imp_resp.status(), StatusCode::CREATED);
    let imp_body = response_json(imp_resp).await;
    let imp_text = serde_json::to_string(&imp_body).unwrap();
    assert!(!imp_text.contains("claude-opus-secret"));
    assert!(!imp_text.contains("sk-forbidden"));
    assert!(!imp_text.contains("comp-123"));
    assert_eq!(imp_body["bot"]["owner_user_id"], "emp-tpl-1");
    assert!(imp_body["bot"].get("model").is_none());
    assert!(imp_body["bot"].get("inferenceConfig").is_none());
    let imported_ent_bot_id = Uuid::parse_str(imp_body["botId"].as_str().unwrap()).unwrap();
    let ent_db_row: (String, Option<Value>) =
        sqlx::query_as("SELECT owner_user_id, inference_config FROM bots WHERE id = $1")
            .bind(imported_ent_bot_id)
            .fetch_one(&ent_app.pool)
            .await
            .unwrap();
    assert_eq!(ent_db_row.0, "emp-tpl-1");
    assert!(ent_db_row.1.is_none());

    // Unpublish also returns sanitized metadata with no forbidden fields
    let unpub_resp = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/channel-messages/{}/bot-template", msg.id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(json!({ "action": "unpublish" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(unpub_resp.status(), StatusCode::OK);
    let unpub_body = response_json(unpub_resp).await;
    assert_eq!(
        unpub_body["message"]["metadata"]["cardState"],
        "unpublished"
    );
    let unpub_text = serde_json::to_string(&unpub_body).unwrap();
    assert!(!unpub_text.contains("claude-opus-secret"));
    assert!(!unpub_text.contains("sk-forbidden"));
    assert!(!unpub_text.contains("comp-123"));
}
