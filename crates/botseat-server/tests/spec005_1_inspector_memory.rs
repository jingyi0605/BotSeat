//! Real PG17 E2E integration tests for Spec 005.1 Stage 1:
//! - `client-bootstrap` extended bot & group fields (personal vs enterprise sanitization)
//! - `PATCH /api/v0/bots/:id` with `targetComputerId`/`assignedComputerId` (set & clear to null),
//!   `imageGenerationEnabled`, `notificationsEnabled`, `identityRecognition`, `model` set/clear & enterprise 403
//! - `restore_identity_revision` returns `{ revision, bot }` and `identity-changed` timeline event carries `previousRevisionId`
//! - Memory CRUD `reason` persisted into snapshot changes, `total`/`limit`, `pre_curation` `expiresAt`, curation `timeZone`
//! - Group `DELETE /api/v0/channels/:id/avatar` and `goalCriteria`-only update on `PATCH /api/v0/channels/:id/coordination`

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app() -> TestApp {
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

fn ent_json_req(method: &str, uri: &str, token: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("X-BotSeat-Client-Capabilities", ENTERPRISE_CAPS_HEADER)
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn spec005_1_bot_settings_identity_memory_and_group_contracts() {
    let app = personal_app().await;

    // 1. Create two bots (second one for group member test)
    let resp1 = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({
                "name": "Planner Bot",
                "title": "Chief Planner",
                "description": "Plans tasks",
                "instructions": "Initial role v1",
            }),
        ))
        .await;
    assert_eq!(resp1.status(), StatusCode::CREATED);
    let created1 = response_json(resp1).await;
    let bot_id = Uuid::parse_str(created1["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(created1["dmChannelId"].as_str().unwrap()).unwrap();

    let resp2 = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Helper Bot" }),
        ))
        .await;
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let created2 = response_json(resp2).await;
    let bot2_id = Uuid::parse_str(created2["bot"]["id"].as_str().unwrap()).unwrap();

    // 2. Patch bot with targetComputerId, imageGenerationEnabled, notificationsEnabled, identityRecognition, model
    let fake_comp_id = Uuid::new_v4();
    let patch_resp = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            json!({
                "assignedComputerId": fake_comp_id,
                "imageGenerationEnabled": false,
                "notificationsEnabled": false,
                "voice": "zh_female_vv_uranus_bigtts",
                "identityRecognition": "Updated role v2",
                "model": { "providerId": "openai", "modelId": "gpt-5", "reasoning": "high" }
            }),
        ))
        .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patched = response_json(patch_resp).await;
    assert_eq!(patched["bot"]["targetComputerId"], json!(fake_comp_id));
    assert_eq!(patched["bot"]["imageGenerationEnabled"], json!(false));
    assert_eq!(patched["bot"]["notificationsEnabled"], json!(false));
    assert_eq!(patched["bot"]["notifyLevel"], json!("off"));
    assert_eq!(patched["bot"]["voice"], json!("zh_female_vv_uranus_bigtts"));
    assert_eq!(patched["bot"]["instructions"], json!("Updated role v2"));
    assert_eq!(patched["bot"]["model"]["providerId"], json!("openai"));
    assert_eq!(patched["bot"]["model"]["modelId"], json!("gpt-5"));

    // Verify client-bootstrap includes extended bot fields
    let boot_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let boot = response_json(boot_resp).await;
    let boot_bot = boot["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == json!(bot_id))
        .expect("bot in bootstrap");
    assert_eq!(boot_bot["targetComputerId"], json!(fake_comp_id));
    assert_eq!(boot_bot["imageGenerationEnabled"], json!(false));
    assert_eq!(boot_bot["notificationsEnabled"], json!(false));
    assert_eq!(boot_bot["voice"], json!("zh_female_vv_uranus_bigtts"));
    assert_eq!(boot_bot["instructions"], json!("Updated role v2"));
    assert_eq!(boot_bot["model"]["modelId"], json!("gpt-5"));

    // Clear targetComputerId & model back to null
    let clear_resp = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            json!({
                "targetComputerId": null,
                "model": null,
                "notificationsEnabled": true
            }),
        ))
        .await;
    assert_eq!(clear_resp.status(), StatusCode::OK);
    let cleared = response_json(clear_resp).await;
    assert!(cleared["bot"]["targetComputerId"].is_null());
    assert!(cleared["bot"]["model"].is_null());
    assert_eq!(cleared["bot"]["notificationsEnabled"], json!(true));

    // Opt the bot out of any cloud computer: headless_only also drops an explicit binding.
    let bind_resp = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            json!({ "targetComputerId": fake_comp_id }),
        ))
        .await;
    assert_eq!(bind_resp.status(), StatusCode::OK);
    let none_resp = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            json!({ "environmentMode": "headless_only", "targetComputerId": fake_comp_id }),
        ))
        .await;
    assert_eq!(none_resp.status(), StatusCode::OK);
    let none_bot = response_json(none_resp).await;
    assert_eq!(none_bot["bot"]["environmentMode"], json!("headless_only"));
    assert!(none_bot["bot"]["targetComputerId"].is_null());

    let boot_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let boot = response_json(boot_resp).await;
    let boot_bot = boot["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == json!(bot_id))
        .expect("bot in bootstrap");
    assert_eq!(boot_bot["environmentMode"], json!("headless_only"));

    let bad_mode = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            json!({ "environmentMode": "nope" }),
        ))
        .await;
    assert_eq!(bad_mode.status(), StatusCode::BAD_REQUEST);

    let restore_resp = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            json!({ "environmentMode": "default_shared", "targetComputerId": null }),
        ))
        .await;
    assert_eq!(restore_resp.status(), StatusCode::OK);
    let restored = response_json(restore_resp).await;
    assert_eq!(restored["bot"]["environmentMode"], json!("default_shared"));

    // 3. Verify identity timeline event has previousRevisionId & restore returns { revision, bot }
    let revs_resp = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/bots/{bot_id}/identity/revisions"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(revs_resp.status(), StatusCode::OK);
    let revs_json = response_json(revs_resp).await;
    let revs = revs_json["revisions"].as_array().unwrap();
    assert_eq!(revs.len(), 2); // baseline + owner update
    let baseline_id = revs[1]["id"].as_str().unwrap();

    let hist_resp = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/channels/{dm_id}/history"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(hist_resp.status(), StatusCode::OK);
    let hist = response_json(hist_resp).await;
    let id_evt = hist["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["metadata"]["event"] == json!("identity-changed"))
        .expect("identity-changed timeline event");
    assert_eq!(id_evt["metadata"]["previousRevisionId"], json!(baseline_id));

    let restore_resp = app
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
    assert_eq!(restore_resp.status(), StatusCode::OK);
    let restored = response_json(restore_resp).await;
    assert_eq!(restored["bot"]["instructions"], json!("Initial role v1"));

    // 4. Memory CRUD with reason, total/limit, and curation timeZone
    let add_mem = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/memories"),
            json!({
                "fact": "Owner prefers concise bullet points",
                "tier": "profile",
                "reason": "Confirmed during onboarding"
            }),
        ))
        .await;
    assert_eq!(add_mem.status(), StatusCode::CREATED);
    let added = response_json(add_mem).await;
    let mem_id = added["memory"]["id"].as_str().unwrap();
    let mem_hash = added["memory"]["fact_hash"]
        .as_str()
        .or_else(|| added["memory"]["factHash"].as_str())
        .unwrap();

    let patch_mem = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}/memories/{mem_id}"),
            json!({
                "fact": "Owner prefers concise Chinese bullet points",
                "tier": "profile",
                "expectedFactHash": mem_hash,
                "reason": "Clarified language preference"
            }),
        ))
        .await;
    assert_eq!(patch_mem.status(), StatusCode::OK);

    let list_mem = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/bots/{bot_id}/memories"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(list_mem.status(), StatusCode::OK);
    let mem_list = response_json(list_mem).await;
    assert_eq!(mem_list["total"], json!(1));
    assert!(mem_list["limit"].as_u64().unwrap() >= 1);

    // Trigger a real curation-origin write so the production hook captures a `pre_curation` snapshot
    let mem_repo = botseat_db::Spec005MemoryRepo::new(app.pool.clone());
    let _ = mem_repo
        .add_memory_fact(&botseat_db::AddMemoryInput {
            bot_id: Some(bot_id),
            owner_user_id: "owner-1".to_owned(),
            scope: botseat_core::MemoryScope::Agent,
            tier: botseat_core::MemoryTier::Note,
            visibility_class: botseat_core::MemoryVisibility::PersonalPrivate,
            fact: "Curation summary note".to_owned(),
            logical_id: None,
            importance: 0.5,
            origin: "curation".to_owned(),
            source: "curation".to_owned(),
            run_id: Some(botseat_core::ids::new_uuid_v7()),
            actor_user_id: Some("owner-1".to_owned()),
            ownership_epoch: 1,
            reason: Some("Daily curation pass".to_owned()),
        })
        .await
        .expect("curation write creates pre_curation snapshot");

    let snaps_resp = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/bots/{bot_id}/memory-snapshots"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(snaps_resp.status(), StatusCode::OK);
    let snaps = response_json(snaps_resp).await;
    let snap_arr = snaps["snapshots"].as_array().unwrap();
    let pre = snap_arr
        .iter()
        .find(|s| s["kind"].as_str() == Some("pre_curation"))
        .expect("pre_curation snapshot listed");
    assert!(
        pre["expiresAt"].as_str().is_some(),
        "pre_curation snapshot must include expiresAt"
    );
    let changes_str = snap_arr
        .iter()
        .map(|s| s["changes"].to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(changes_str.contains("Clarified language preference"));

    let cur_resp = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/bots/{bot_id}/memory-curation"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cur_resp.status(), StatusCode::OK);
    let cur = response_json(cur_resp).await;
    assert!(
        cur["curation"]["timeZone"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    let cur_patch = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}/memory-curation"),
            json!({ "enabled": false, "time": "04:30" }),
        ))
        .await;
    assert_eq!(cur_patch.status(), StatusCode::OK);
    let cur_patched = response_json(cur_patch).await;
    assert_eq!(cur_patched["curation"]["enabled"], json!(false));
    assert_eq!(cur_patched["curation"]["scheduleTime"], json!("04:30"));

    // 5. Group avatar PUT + DELETE, goalCriteria-only update, and bootstrap group fields
    let create_grp = app
        .send(json_req(
            "POST",
            "/api/v0/channels",
            json!({
                "kind": "group",
                "name": "Ops Squad",
                "memberBotIds": [bot_id, bot2_id]
            }),
        ))
        .await;
    assert_eq!(create_grp.status(), StatusCode::CREATED);
    let grp_json = response_json(create_grp).await;
    let grp_id = Uuid::parse_str(grp_json["channel"]["id"].as_str().unwrap()).unwrap();

    let put_grp_av = app
        .send(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v0/channels/{grp_id}/avatar"))
                .body(Body::from(vec![0x89u8, b'P', b'N', b'G', 1, 2, 3, 4]))
                .unwrap(),
        )
        .await;
    assert_eq!(put_grp_av.status(), StatusCode::OK);

    // Enable coordinated mode with title + criteria
    let coord1 = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/channels/{grp_id}/coordination"),
            json!({
                "groupMode": "coordinated",
                "coordinatorBotId": bot_id,
                "wakePolicy": "chief_first",
                "goalTitle": "Ship v2",
                "goalCriteria": "All tests pass"
            }),
        ))
        .await;
    assert_eq!(coord1.status(), StatusCode::OK);

    // Update ONLY goalCriteria (without passing goalTitle)
    let coord2 = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/channels/{grp_id}/coordination"),
            json!({
                "goalCriteria": "All tests pass and docs updated"
            }),
        ))
        .await;
    assert_eq!(coord2.status(), StatusCode::OK);
    let coord2_json = response_json(coord2).await;
    assert_eq!(coord2_json["goal"]["title"], json!("Ship v2"));
    assert_eq!(
        coord2_json["goal"]["criteria"],
        json!("All tests pass and docs updated")
    );

    // Verify bootstrap exposes group hasAvatar, avatarUrl, coordinatorBotId, wakePolicy
    let boot2 = response_json(
        app.send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let boot_grp = boot2["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(grp_id))
        .expect("group in bootstrap");
    assert_eq!(boot_grp["hasAvatar"], json!(true));
    assert!(
        boot_grp["avatarUrl"]
            .as_str()
            .is_some_and(|u| u.starts_with(&format!("/api/v0/channels/{grp_id}/avatar?v="))),
        "group avatarUrl must include ?v= version query: {:?}",
        boot_grp["avatarUrl"]
    );
    assert_eq!(boot_grp["coordinatorBotId"], json!(bot_id));
    assert_eq!(boot_grp["wakePolicy"], json!("chief_first"));

    // Delete group avatar
    let del_grp_av = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v0/channels/{grp_id}/avatar"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_grp_av.status(), StatusCode::OK);

    let boot3 = response_json(
        app.send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let boot_grp_after = boot3["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(grp_id))
        .unwrap();
    assert_eq!(boot_grp_after["hasAvatar"], json!(false));
    assert!(boot_grp_after["avatarUrl"].is_null());
}

#[tokio::test]
async fn spec005_1_enterprise_hides_model_and_voice_and_rejects_model_override() {
    let app = TestApp::new_enterprise("ent-spec005-1", None).await;
    let token = "ent-spec005-1-session-token";
    let token_hash = botseat_core::sha256_hex(token.as_bytes());
    sqlx::query(
        "INSERT INTO users (id, username, account_source) VALUES ('emp-spec005-1', 'emp0051', 'hub_shadow')",
    )
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO sessions (id, user_id, token_hash, source, expires_at, created_at)
        VALUES ($1, 'emp-spec005-1', $2, 'hub_shadow', now() + interval '1 hour', now())
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(&token_hash)
    .execute(&app.pool)
    .await
    .unwrap();

    let created_resp = app
        .send(ent_json_req(
            "POST",
            "/api/v0/bots",
            token,
            json!({ "name": "Enterprise Bot" }),
        ))
        .await;
    assert_eq!(created_resp.status(), StatusCode::CREATED);
    let created = response_json(created_resp).await;
    let bot_id = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();

    // Enterprise rejects model override with 403 enterprise_model_managed_by_hub
    let bad_patch = app
        .send(ent_json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}"),
            token,
            json!({ "model": { "providerId": "openai", "modelId": "gpt-5" } }),
        ))
        .await;
    assert_eq!(bad_patch.status(), StatusCode::FORBIDDEN);
    let err_json = response_json(bad_patch).await;
    assert_eq!(
        err_json["error"]["code"]
            .as_str()
            .or_else(|| err_json["error"].as_str())
            .or_else(|| err_json["code"].as_str()),
        Some("enterprise_model_managed_by_hub")
    );

    // Enterprise bootstrap strips model & voice
    let boot_resp = app
        .send(
            Request::builder()
                .uri("/api/v0/client-bootstrap")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("X-BotSeat-Client-Capabilities", ENTERPRISE_CAPS_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let boot = response_json(boot_resp).await;
    let ent_bot = boot["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == json!(bot_id))
        .expect("enterprise bot in bootstrap");
    assert!(ent_bot["voice"].is_null());
    assert!(ent_bot.get("model").is_none());
}
