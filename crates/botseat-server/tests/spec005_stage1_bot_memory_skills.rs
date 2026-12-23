//! Real PG17 E2E integration tests for Spec 005 Stage 1 (`FP-026`, `FP-027`, `FP-029`):
//! - Bot lifecycle, exclusive single-owner guard, enterprise `403 enterprise_model_managed_by_hub`,
//!   `/api/v0/bots/:id/retry` & `/api/bots/:id/retry`, safe avatar headers, `TodoWrite`, BotRecipe enterprise sanitization
//! - Identity revisions (`setIdentity`), foreground-only enforcement, 50-rev cap, no-fulltext timeline event, owner restore
//! - Tiered memory (`agent` vs `user` isolation), persistent `memory_revisions`, 30 rolling + 7d `pre_curation` snapshots,
//!   permanent `forget` erasure across ALL snapshots & changes, clear-all snapshot deletion, curation guardrails & 1,000-fact perf
//! - Shared, private, and plugin read-only skills library

mod common;

use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_db::{Spec005MemoryRepo, Spec005SkillRepo};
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
async fn stage1_bot_lifecycle_ownership_enterprise_model_block_and_template_sanitization() {
    let app = personal_app_no_auth().await;

    // 1. Create Bot (personal space)
    let resp = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({
                "name": "Alpha Bot",
                "description": "Personal assistant",
                "instructions": "Initial instructions",
                "color": "#3b82f6",
                "model": "gpt-5"
            }),
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created = response_json(resp).await;
    let bot_id = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(created["dmChannelId"].as_str().unwrap()).unwrap();

    // 2. Upload & fetch avatar with strict security headers
    let put_av = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v0/bots/{bot_id}/avatar"))
                .body(Body::from(vec![0x89u8, b'P', b'N', b'G', 1, 2, 3, 4]))
                .unwrap(),
        )
        .await;
    assert_eq!(put_av.status(), StatusCode::OK);

    let get_av = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{bot_id}/avatar"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_av.status(), StatusCode::OK);
    assert_eq!(
        get_av
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        get_av
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap(),
        "default-src 'none'; sandbox"
    );

    // 3. Retry endpoint works on BOTH `/api/v0/bots/:id/retry` and `/api/bots/:id/retry` -> 202
    let retry_v0 = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/bots/{bot_id}/retry"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(retry_v0.status(), StatusCode::ACCEPTED);
    let retry_compat = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/bots/{bot_id}/retry"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(retry_compat.status(), StatusCode::ACCEPTED);

    // 4. Bot TodoWrite writes to independent `bot_todo_items` table
    let todo_resp = app
        .send(internal_tool_req(json!({
            "toolName": "TodoWrite",
            "botId": bot_id,
            "arguments": {
                "todos": [
                    { "id": "t1", "content": "Draft outline", "status": "in_progress" },
                    { "id": "t2", "content": "Verify facts", "status": "pending" }
                ]
            }
        })))
        .await;
    assert_eq!(todo_resp.status(), StatusCode::OK);
    let detail = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{bot_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(detail["todos"].as_array().unwrap().len(), 2);

    // 5. Role template share card & installation (filters [note]/[episode])
    let share = app
        .send(internal_tool_req(json!({
            "toolName": "CreateBotShareJson",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "recipe": {
                    "profile": { "name": "Template Analyst", "description": "Analyzes filings" },
                    "memory": [
                        { "kind": "profile", "content": "Uses APA citations" },
                        { "kind": "note", "content": "Should be filtered out" },
                        { "kind": "log", "content": "[episode] transient" }
                    ],
                    "skills": [{ "name": "sec-filing", "content": "Check 10-K risk factors" }],
                    "routines": [],
                    "plugins": [],
                    "visibility": "team"
                }
            }
        })))
        .await;
    assert_eq!(share.status(), StatusCode::OK);
    let share_body = response_json(share).await;
    let share_msg_id = share_body["message"]["id"].as_str().unwrap();

    let get_recipe = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v0/channel-messages/{share_msg_id}/bot-template/recipe"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_recipe.status(), StatusCode::OK);
    let recipe_json = response_json(get_recipe).await;
    assert_eq!(recipe_json["recipe"]["memory"].as_array().unwrap().len(), 1);

    let install = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{share_msg_id}/bot-template"),
            json!({ "nameOverride": "Installed Analyst" }),
        ))
        .await;
    assert_eq!(install.status(), StatusCode::CREATED);
    let installed = response_json(install).await;
    assert_eq!(installed["bot"]["name"], "Installed Analyst");

    // 6. Enterprise space rejects custom model writes with `403 enterprise_model_managed_by_hub`
    let ent_app = TestApp::new_enterprise("ent-test", None).await;
    // Seed user & session in enterprise app
    let token = "ent-session-tok-123456";
    let token_hash = botseat_core::sha256_hex(token.as_bytes());
    sqlx::query(
        "INSERT INTO users (id, username, account_source) VALUES ('emp-1', 'emp1', 'hub_shadow')",
    )
    .execute(&ent_app.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO sessions (id, user_id, token_hash, source, expires_at) VALUES ('sess-1', 'emp-1', $1, 'hub_shadow', now() + interval '1 day')")
        .bind(&token_hash)
        .execute(&ent_app.pool)
        .await
        .unwrap();

    let blocked_create = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/bots")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(
                    json!({ "name": "Ent Bot", "model": "claude-custom" }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(blocked_create.status(), StatusCode::FORBIDDEN);
    let blocked_body = response_json(blocked_create).await;
    assert_eq!(
        blocked_body["error"]["code"],
        "enterprise_model_managed_by_hub"
    );

    // Create without model succeeds, then PATCH with model fails with 403
    let ok_ent = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/bots")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(json!({ "name": "Ent Bot" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(ok_ent.status(), StatusCode::CREATED);
    let ent_bot_id = response_json(ok_ent).await["bot"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let blocked_patch = ent_app
        .send(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v0/bots/{ent_bot_id}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::from(json!({ "model": "custom-1" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(blocked_patch.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(blocked_patch).await["error"]["code"],
        "enterprise_model_managed_by_hub"
    );

    // Second user cannot access emp-1's bot (`403 bot_ownership_forbidden`)
    let tok2 = "ent-session-tok-user2";
    let tok2_hash = botseat_core::sha256_hex(tok2.as_bytes());
    sqlx::query(
        "INSERT INTO users (id, username, account_source) VALUES ('emp-2', 'emp2', 'hub_shadow')",
    )
    .execute(&ent_app.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO sessions (id, user_id, token_hash, source, expires_at) VALUES ('sess-2', 'emp-2', $1, 'hub_shadow', now() + interval '1 day')")
        .bind(&tok2_hash)
        .execute(&ent_app.pool)
        .await
        .unwrap();
    let stolen = ent_app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{ent_bot_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {tok2}"))
                .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(stolen.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(stolen).await["error"]["code"],
        "bot_ownership_forbidden"
    );
}

#[tokio::test]
async fn stage1_identity_revisions_memory_snapshots_permanent_erasure_and_1000_fact_perf() {
    let app = personal_app_no_auth().await;

    let created = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Memory Bot", "instructions": "Original baseline identity" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(created["dmChannelId"].as_str().unwrap()).unwrap();

    // 1. Foreground bot_dm UpdateProfile succeeds, inserts baseline + new revision, appends no-fulltext timeline event
    let id_ok = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateProfile",
            "botId": bot_id,
            "channelId": dm_id,
            "runOrigin": "user",
            "arguments": { "identity_append": "Always double check math." }
        })))
        .await,
    )
    .await;
    assert_eq!(id_ok["ok"], true);
    assert!(
        id_ok["result"]
            .as_str()
            .unwrap()
            .contains("identity updated")
    );

    // Non-foreground (routine) UpdateProfile refuses identity write WITHOUT blocking name change
    let id_refused = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateProfile",
            "botId": bot_id,
            "channelId": dm_id,
            "runOrigin": "routine",
            "arguments": { "identity": "Hijacked", "name": "Memory Bot Renamed" }
        })))
        .await,
    )
    .await;
    assert!(id_refused["result"].as_str().unwrap().contains("refused:"));
    assert!(
        id_refused["result"]
            .as_str()
            .unwrap()
            .contains("profile fields updated")
    );

    // Verify timeline message does NOT contain full identity text
    let history = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/channels/{dm_id}/history"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let msgs = history["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["metadata"]["event"], "identity-changed");
    assert!(
        !msgs[0]["content"]
            .as_str()
            .unwrap()
            .contains("Original baseline identity")
    );

    // Verify baseline + agent revisions exist and owner can restore baseline
    let revs = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{bot_id}/identity/revisions"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let rev_list = revs["revisions"].as_array().unwrap();
    assert_eq!(rev_list.len(), 2);
    let baseline_id = rev_list.iter().find(|r| r["source"] == "baseline").unwrap()["id"]
        .as_str()
        .unwrap();

    let restored = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/v0/bots/{bot_id}/identity/revisions/{baseline_id}/restore"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);

    // 2. Memory facts, same-run merge, pre_curation snapshot, and permanent forget erasure across ALL snapshots
    let secret_fact = "Owner secret recovery PIN is 849201";
    let add1 = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/memories"),
            json!({ "fact": secret_fact, "tier": "profile" }),
        ))
        .await,
    )
    .await;
    let mem1_id = add1["memory"]["id"].as_str().unwrap().to_owned();
    let mem1_logical = add1["memory"]["logical_id"].as_str().unwrap().to_owned();

    // Add a second fact under source=curation (creates pre_curation snapshot containing secret_fact!)
    let curation_run = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status) VALUES ($1, $2, 'curation', 'running')",
    )
    .bind(curation_run)
    .bind(bot_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let _ = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateMemory",
            "botId": bot_id,
            "runId": curation_run,
            "runOrigin": "curation",
            "arguments": { "action": "add", "fact": "Merged fact from curation", "tier": "log" }
        })))
        .await;

    // Curation forbids forget/replace and retiring owner facts
    let cur_forget = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateMemory",
            "botId": bot_id,
            "runId": curation_run,
            "runOrigin": "curation",
            "arguments": { "action": "forget", "id": mem1_id }
        })))
        .await,
    )
    .await;
    assert_eq!(cur_forget["ok"], false);
    assert!(cur_forget["result"].as_str().unwrap().contains("refused:"));

    let cur_retire_owner = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "RetireMemory",
            "botId": bot_id,
            "runId": curation_run,
            "runOrigin": "curation",
            "arguments": { "id": mem1_id, "reason": "stale" }
        })))
        .await,
    )
    .await;
    assert_eq!(cur_retire_owner["ok"], false);
    assert!(
        cur_retire_owner["result"]
            .as_str()
            .unwrap()
            .contains("refused:")
    );

    // Owner permanently deletes mem1 -> MUST scrub secret_fact from EVERY rolling & pre_curation snapshot!
    let del_resp = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v0/bots/{bot_id}/memories/{mem1_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    let snaps = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{bot_id}/memory-snapshots"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let snaps_serialized = snaps.to_string();
    assert!(
        !snaps_serialized.contains("849201"),
        "Permanent forget leaked text in snapshots: {snaps_serialized}"
    );
    assert!(snaps_serialized.contains(&mem1_logical));

    // Clear all memories deletes all snapshots while preserving & incrementing `memory_revisions`!
    let mem_repo = Spec005MemoryRepo::new(app.pool.clone());
    let rev_before = mem_repo
        .get_memory_revision(&format!("agent:{bot_id}"))
        .await
        .unwrap();
    let clear = response_json(
        app.send(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v0/bots/{bot_id}/memories"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(clear["ok"], true);
    assert!(clear["revision"].as_i64().unwrap() > rev_before);
    let snaps_after_clear = mem_repo.list_memory_snapshots(bot_id).await.unwrap();
    assert!(snaps_after_clear.is_empty());

    // 3. Performance NFR 1.3: Bot with 1,000 active facts writes snapshot & trims in < 300 ms
    let mut tx = app.pool.begin().await.unwrap();
    for i in 0..999 {
        sqlx::query(
            r#"
            INSERT INTO memory_facts (
                id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                fact, fact_hash, logical_id, source_ordinal, importance, origin,
                ownership_epoch, created_at, updated_at
            )
            VALUES ($1, $2, 'local-owner', $3, 'agent', 'log', 'personal_private',
                    $4, $5, $6, $7, 0.5, 'extract', 1, now(), now())
            "#,
        )
        .bind(Uuid::now_v7())
        .bind(bot_id)
        .bind(format!("bot:{bot_id}"))
        .bind(format!("Fact number {i} for perf test"))
        .bind(botseat_core::sha256_hex(format!("perf-{i}").as_bytes()))
        .bind(format!("lid-{i}"))
        .bind(i)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let start = Instant::now();
    let add_1000 = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/memories"),
            json!({ "fact": "1000th active memory fact", "tier": "profile" }),
        ))
        .await;
    let elapsed = start.elapsed();
    assert_eq!(add_1000.status(), StatusCode::CREATED);
    assert!(
        elapsed.as_millis() < 300,
        "1,000-fact memory snapshot mutation took {}ms (NFR budget < 300ms)",
        elapsed.as_millis()
    );
}

#[tokio::test]
async fn stage1_skills_library_shared_private_and_plugin_readonly_protection() {
    let app = personal_app_no_auth().await;
    let bot_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Skill Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();

    // Shared skill (`botId = null`)
    let s1 = app
        .send(json_req(
            "POST",
            "/api/v0/plugin-skills",
            json!({
                "name": "Code Review",
                "slug": "code-review",
                "description": "Review PRs cleanly",
                "body": "Always inspect edge cases."
            }),
        ))
        .await;
    assert_eq!(s1.status(), StatusCode::CREATED);

    // Duplicate slug in same shared scope -> 409 conflict
    let dup = app
        .send(json_req(
            "POST",
            "/api/v0/plugin-skills",
            json!({
                "name": "Code Review",
                "slug": "code-review",
                "body": "Duplicate body"
            }),
        ))
        .await;
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // Bot-private skill with same slug is allowed (distinct scope)
    let priv_s = app
        .send(json_req(
            "POST",
            "/api/v0/plugin-skills",
            json!({
                "botId": bot_id,
                "name": "Bot Private Review",
                "slug": "code-review",
                "body": "Bot-specific checklist"
            }),
        ))
        .await;
    assert_eq!(priv_s.status(), StatusCode::CREATED);

    // Plugin read-only skill cannot be updated or deleted via custom skill API (`403`)
    let skill_repo = Spec005SkillRepo::new(app.pool.clone());
    let plugin_skill = skill_repo
        .create_skill(
            None,
            "plugin-bundled",
            "Plugin Bundled",
            Some("From plugin"),
            &json!({}),
            "Read-only plugin instructions",
            Some("com.botseat.maps"),
        )
        .await
        .unwrap();

    let edit_ro = app
        .send(json_req(
            "PUT",
            &format!("/api/v0/plugin-skills/{}", plugin_skill.id),
            json!({ "body": "overwrite" }),
        ))
        .await;
    assert_eq!(edit_ro.status(), StatusCode::FORBIDDEN);

    let del_ro = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v0/plugin-skills/{}", plugin_skill.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_ro.status(), StatusCode::FORBIDDEN);

    // Deterministic catalog order: shared -> private -> plugin
    let catalog1 = skill_repo
        .load_deterministic_catalog_for_bot(bot_id)
        .await
        .unwrap();
    let catalog2 = skill_repo
        .load_deterministic_catalog_for_bot(bot_id)
        .await
        .unwrap();
    assert_eq!(catalog1.len(), 3);
    assert_eq!(catalog1, catalog2);
    assert!(catalog1[0].bot_id.is_none() && catalog1[0].source_plugin_id.is_none());
    assert_eq!(catalog1[1].bot_id, Some(bot_id));
    assert_eq!(
        catalog1[2].source_plugin_id.as_deref(),
        Some("com.botseat.maps")
    );
}

#[tokio::test]
async fn stage1_p1_internal_tools_run_context_fail_closed_and_curation_guardrails() {
    let app = personal_app_no_auth().await;

    let b1 = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Guard Bot 1" }),
        ))
        .await,
    )
    .await;
    let bot1_id = Uuid::parse_str(b1["bot"]["id"].as_str().unwrap()).unwrap();
    let dm1_id = Uuid::parse_str(b1["dmChannelId"].as_str().unwrap()).unwrap();

    let b2 = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Guard Bot 2" }),
        ))
        .await,
    )
    .await;
    let bot2_id = Uuid::parse_str(b2["bot"]["id"].as_str().unwrap()).unwrap();

    // 1. Fail-closed user memory when channelId is omitted (`P1-1`)
    let no_ch_recall = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "RecallMemory",
            "botId": bot1_id,
            "arguments": { "scope": "user", "query": "test" }
        })))
        .await,
    )
    .await;
    assert_eq!(no_ch_recall["ok"], false);
    assert!(
        no_ch_recall["result"]
            .as_str()
            .unwrap()
            .contains("refused:")
    );

    let no_ch_write = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateMemory",
            "botId": bot1_id,
            "arguments": { "scope": "user", "fact": "should not write without channel" }
        })))
        .await,
    )
    .await;
    assert_eq!(no_ch_write["ok"], false);

    // 2. Authoritative PG `runId` verification rejects spoofing (`P1-1`)
    let fake_run = Uuid::now_v7();
    let bad_run_resp = app
        .send(internal_tool_req(json!({
            "toolName": "ListMemory",
            "botId": bot1_id,
            "runId": fake_run,
            "arguments": {}
        })))
        .await;
    assert_eq!(bad_run_resp.status(), StatusCode::FORBIDDEN);

    let real_sub_run = Uuid::now_v7();
    sqlx::query("INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'subagent', 'running')")
        .bind(real_sub_run)
        .bind(bot1_id)
        .bind(dm1_id)
        .execute(&app.pool)
        .await
        .unwrap();

    // Spoofing botId against another bot's runId -> 403
    let spoof_bot = app
        .send(internal_tool_req(json!({
            "toolName": "ListMemory",
            "botId": bot2_id,
            "runId": real_sub_run,
            "arguments": {}
        })))
        .await;
    assert_eq!(spoof_bot.status(), StatusCode::FORBIDDEN);

    // Spoofing runOrigin ('user' instead of 'subagent') -> 403
    let spoof_origin = app
        .send(internal_tool_req(json!({
            "toolName": "ListMemory",
            "botId": bot1_id,
            "runId": real_sub_run,
            "runOrigin": "user",
            "isSubagent": true,
            "arguments": {}
        })))
        .await;
    assert_eq!(spoof_origin.status(), StatusCode::FORBIDDEN);

    // Spoofing isSubagent=false on a real subagent run -> 403
    let spoof_sub = app
        .send(internal_tool_req(json!({
            "toolName": "ListMemory",
            "botId": bot1_id,
            "runId": real_sub_run,
            "isSubagent": false,
            "arguments": {}
        })))
        .await;
    assert_eq!(spoof_sub.status(), StatusCode::FORBIDDEN);

    // 3. Live Daily Curation Hard Guardrails wired in `internal_tools.rs` (`P1-2`)
    // Seed 1 owner fact + 6 non-owner facts (total = 7 -> max retire budget = max(3, floor(7*0.2)) = 3)
    let owner_add = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot1_id}/memories"),
            json!({ "fact": "Owner rule: never delete this", "tier": "profile" }),
        ))
        .await,
    )
    .await;
    let owner_lid = owner_add["memory"]["logical_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut non_owner_lids = Vec::new();
    for i in 0..6 {
        let r = response_json(
            app.send(internal_tool_req(json!({
                "toolName": "UpdateMemory",
                "botId": bot1_id,
                "channelId": dm1_id,
                "arguments": { "scope": "agent", "fact": format!("Tool fact #{i}"), "tier": "log" }
            })))
            .await,
        )
        .await;
        non_owner_lids.push(r["memory"]["logical_id"].as_str().unwrap().to_owned());
    }

    // Manual curation run endpoint must honestly defer (NOT fake completed or advance last_run_at)
    let manual_run = app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/bots/{bot1_id}/memory-curation/run"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(manual_run.status(), StatusCode::ACCEPTED);
    let manual_body = response_json(manual_run).await;
    assert_eq!(manual_body["status"], "deferred");
    assert_eq!(manual_body["queued"], true);

    let curation_run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status) VALUES ($1, $2, 'curation', 'running')",
    )
    .bind(curation_run_id)
    .bind(bot1_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // Owner fact cannot be retired by curation
    let retire_owner = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "RetireMemory",
            "botId": bot1_id,
            "runId": curation_run_id,
            "runOrigin": "curation",
            "arguments": { "logicalId": owner_lid, "reason": "stale" }
        })))
        .await,
    )
    .await;
    assert_eq!(retire_owner["ok"], false);
    assert!(retire_owner["result"].as_str().unwrap().contains("owner"));

    // Retire 3 non-owner facts succeeds; 4th hits retire budget (`hitGuardrail = true`)
    for lid in &non_owner_lids[..3] {
        let ok = response_json(
            app.send(internal_tool_req(json!({
                "toolName": "RetireMemory",
                "botId": bot1_id,
                "runId": curation_run_id,
                "runOrigin": "curation",
                "arguments": { "logicalId": lid, "reason": "merged" }
            })))
            .await,
        )
        .await;
        assert_eq!(ok["ok"], true);
    }
    let retire_4th = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "RetireMemory",
            "botId": bot1_id,
            "runId": curation_run_id,
            "runOrigin": "curation",
            "arguments": { "logicalId": non_owner_lids[3], "reason": "over budget" }
        })))
        .await,
    )
    .await;
    assert_eq!(retire_4th["ok"], false);
    assert_eq!(retire_4th["hitGuardrail"], true);

    // Curation forbids forget & replace
    for forbidden_action in ["forget", "replace"] {
        let res = response_json(
            app.send(internal_tool_req(json!({
                "toolName": "UpdateMemory",
                "botId": bot1_id,
                "runId": curation_run_id,
                "runOrigin": "curation",
                "arguments": { "action": forbidden_action, "logicalId": non_owner_lids[4], "fact": "x" }
            })))
            .await,
        )
        .await;
        assert_eq!(res["ok"], false);
    }

    // Curation allows up to 10 new facts; 11th refused with `hitGuardrail = true`
    for i in 0..10 {
        let res = response_json(
            app.send(internal_tool_req(json!({
                "toolName": "UpdateMemory",
                "botId": bot1_id,
                "runId": curation_run_id,
                "runOrigin": "curation",
                "arguments": { "action": "add", "fact": format!("Curated synthesis #{i}") }
            })))
            .await,
        )
        .await;
        assert_eq!(res["ok"], true);
    }
    let add_11th = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateMemory",
            "botId": bot1_id,
            "runId": curation_run_id,
            "runOrigin": "curation",
            "arguments": { "action": "add", "fact": "Curated synthesis #11 over budget" }
        })))
        .await,
    )
    .await;
    assert_eq!(add_11th["ok"], false);
    assert_eq!(add_11th["hitGuardrail"], true);

    // WakeParent allowed at most once per curation run
    let wake1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "WakeParent",
            "botId": bot1_id,
            "runId": curation_run_id,
            "runOrigin": "curation",
            "arguments": { "message": "Found contradiction A vs B" }
        })))
        .await,
    )
    .await;
    assert_eq!(wake1["ok"], true);
    let wake2 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "WakeParent",
            "botId": bot1_id,
            "runId": curation_run_id,
            "runOrigin": "curation",
            "arguments": { "message": "Second wake forbidden" }
        })))
        .await,
    )
    .await;
    assert_eq!(wake2["ok"], false);
}

#[tokio::test]
async fn update_avatar_tool_inspects_crops_head_sets_and_clears_bot_avatar() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    let app = personal_app_no_auth().await;

    // Create bot
    let created = response_json(
        app.send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/bots")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "铁力" }).to_string()))
                .unwrap(),
        )
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(created["dmChannelId"].as_str().unwrap()).unwrap();

    // Build a valid 40x80 portrait PNG (top half red = head/upper body, bottom half blue)
    let portrait_png = make_test_portrait_png(40, 80);
    let png_b64 = B64.encode(&portrait_png);

    // 1. Inspect image before setting -> exact dimensions + multimodal preview returned
    let inspect_res = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateAvatar",
            "botId": bot_id,
            "channelId": dm_id,
            "runOrigin": "user_turn",
            "arguments": {
                "action": "inspect",
                "imageBase64": png_b64,
            }
        })))
        .await,
    )
    .await;
    assert_eq!(inspect_res["ok"], true);
    assert_eq!(inspect_res["result"]["width"], 40);
    assert_eq!(inspect_res["result"]["height"], 80);
    assert!(inspect_res["result"]["previewBase64"].as_str().is_some());

    // 2. Set avatar with head/upper-body crop box
    let set_res = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateAvatar",
            "botId": bot_id,
            "channelId": dm_id,
            "runOrigin": "user_turn",
            "arguments": {
                "action": "set",
                "imageBase64": png_b64,
                "crop": { "x": 0.1, "y": 0.0, "width": 0.8, "height": 0.4 }
            }
        })))
        .await,
    )
    .await;
    assert_eq!(set_res["ok"], true);
    assert_eq!(set_res["result"]["updated"], true);
    assert_eq!(set_res["result"]["cropped"], true);
    assert_eq!(set_res["result"]["width"], 32);
    assert_eq!(set_res["result"]["height"], 32);
    let avatar_url = set_res["result"]["avatarUrl"].as_str().unwrap();
    assert!(avatar_url.starts_with(&format!("/api/v0/bots/{bot_id}/avatar?v=")));

    // 3. GET /api/v0/bots/{id}/avatar serves the cropped PNG with strict safe headers
    let get_av = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{bot_id}/avatar"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_av.status(), StatusCode::OK);
    assert_eq!(
        get_av.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );

    // 4. Clear avatar via UpdateAvatar -> restores default robot avatar (GET returns 404)
    let clear_res = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "UpdateAvatar",
            "botId": bot_id,
            "channelId": dm_id,
            "runOrigin": "user_turn",
            "arguments": { "action": "clear" }
        })))
        .await,
    )
    .await;
    assert_eq!(clear_res["ok"], true);
    assert_eq!(clear_res["result"]["cleared"], true);

    let get_after_clear = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/bots/{bot_id}/avatar"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_after_clear.status(), StatusCode::NOT_FOUND);

    // 5. Re-set then clear via HTTP DELETE /api/v0/bots/{id}/avatar
    let _ = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateAvatar",
            "botId": bot_id,
            "channelId": dm_id,
            "runOrigin": "user_turn",
            "arguments": { "action": "set", "imageBase64": png_b64 }
        })))
        .await;
    let del_resp = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v0/bots/{bot_id}/avatar"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_resp.status(), StatusCode::OK);
}

fn make_test_portrait_png(width: u32, height: u32) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn write_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(tag);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    write_chunk(&mut out, b"IHDR", &ihdr);

    let mut raw = Vec::with_capacity((height * (1 + width * 3)) as usize);
    for y in 0..height {
        raw.push(0); // filter type None
        let (r, g, b) = if y < height / 2 {
            (220u8, 40u8, 40u8)
        } else {
            (40u8, 40u8, 220u8)
        };
        for _ in 0..width {
            raw.extend_from_slice(&[r, g, b]);
        }
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).unwrap();
    let compressed = enc.finish().unwrap();
    write_chunk(&mut out, b"IDAT", &compressed);
    write_chunk(&mut out, b"IEND", &[]);
    out
}
