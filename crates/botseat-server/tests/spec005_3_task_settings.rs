//! Real PG17 integration tests for `Spec 005.3` (Task Executor Profiles & Global Tool Disabling):
//! - `GET/PATCH /api/server-settings/tasks` and `/api/v0/server-settings/tasks`
//! - Strict validation, provider/model/reasoning verification, zero dirty write on failure
//! - Legacy `activity_digests` preservation & selective `compaction_epoch` bump
//! - Enterprise space 403 write guard, GET redaction, non-model write allowance & `Task` 403 guard
//! - Personal space `Task` profile resolution (explicit `executorProfile`, `model`, default fallback,
//!   unknown profile 400, `graphicalAvailable == false` 409, disabled internal tool 403)

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::AuthMode;
use botseat_core::enums::SpaceType;
use botseat_core::event_topics;
use botseat_core::inference::InferenceApiFormat;
use botseat_core::models::InferenceProvider;
use botseat_db::{InferenceProviderRepo, Spec005ChatRepo, Spec005GroupRepo};
use botseat_server::auth::hub_proxy::{HubProxyContext, encode_ed25519_public_key_pem};
use chrono::Utc;
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: Method, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn internal_tool_req(body: Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn seed_provider(app: &TestApp, id: &str, enabled: bool, with_creds: bool, models: Value) {
    let now = Utc::now();
    let provider = InferenceProvider {
        id: id.to_owned(),
        display_name: format!("Provider {id}"),
        api_format: InferenceApiFormat::OpenaiCompletions.as_str().to_owned(),
        base_url: "http://127.0.0.1:9999/v1".to_owned(),
        auth_kind: "api_key".to_owned(),
        credentials_enc: if with_creds {
            Some(vec![1, 2, 3, 4])
        } else {
            None
        },
        models_json: models,
        is_custom: true,
        enabled,
        created_at: now,
        updated_at: now,
    };
    InferenceProviderRepo::new(app.pool.clone())
        .upsert(&provider)
        .await
        .unwrap();
}

#[tokio::test]
async fn personal_task_settings_validation_model_checks_epoch_bump_and_legacy_preservation() {
    let app = personal_app().await;

    // 1. Default GET returns {"executorProfiles":[]} on both /api/ and /api/v0/ paths
    for uri in [
        "/api/server-settings/tasks",
        "/api/v0/server-settings/tasks",
    ] {
        let resp = app
            .send(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(response_json(resp).await, json!({ "executorProfiles": [] }));
    }

    // Seed legacy `activity_digests` key in system_settings(namespace = 'tasks')
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, version, updated_at)
        VALUES ('tasks', '{"activity_digests":{"ch:1":{"summary":"kept"}}}'::jsonb, 1, now())
        ON CONFLICT (namespace) DO UPDATE SET value = EXCLUDED.value
        "#,
    )
    .execute(&app.pool)
    .await
    .unwrap();

    // Seed a bot + DM channel + context_session with a prefixFreeze snapshot to verify Epoch bumps
    let created = response_json(
        app.send(json_req(
            Method::POST,
            "/api/v0/bots",
            json!({ "name": "TaskRunner" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_channel_id = Uuid::parse_str(created["dmChannelId"].as_str().unwrap()).unwrap();

    let session = Spec005ChatRepo::new(app.pool.clone())
        .get_or_create_context_session(bot_id, "channel", &dm_channel_id.to_string())
        .await
        .unwrap();
    let session_id = session.id;
    sqlx::query(
        r#"
        UPDATE context_sessions
        SET compaction_epoch = 1,
            prompt_snapshot = '{"compactionSummary":"keep-me","prefixFreeze":{"version":1}}'::jsonb
        WHERE id = $1
        "#,
    )
    .bind(session_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // Seed two connected providers with explicit model catalogs
    seed_provider(
        &app,
        "openai",
        true,
        true,
        json!([
            {
                "id": "gpt-5-mini",
                "name": "GPT-5 Mini",
                "contextWindow": 128000,
                "reasoningLevels": ["off", "low", "medium"]
            }
        ]),
    )
    .await;
    seed_provider(
        &app,
        "anthropic",
        true,
        true,
        json!([
            {
                "id": "claude-sonnet-4-5",
                "name": "Claude Sonnet 4.5",
                "contextWindow": 200000,
                "reasoningLevels": ["off", "low", "medium", "high"]
            }
        ]),
    )
    .await;
    seed_provider(&app, "disabled-prov", false, true, json!([])).await;

    // 2. Schema / regex errors -> 400 invalid_task_settings
    for bad in [
        json!({ "executorProfiles": [], "unknownField": true }),
        json!({ "executorProfiles": [{ "name": "BadName", "description": "x", "providerId": "openai", "modelId": "gpt-5-mini", "reasoning": "low" }] }),
        json!({ "executorProfiles": [{ "name": "no_reason", "description": "x", "providerId": "openai", "modelId": "gpt-5-mini" }] }),
        json!({ "executorProfiles": [{ "name": "bad_prov", "description": "x", "providerId": "openai/bad", "modelId": "gpt-5-mini", "reasoning": "low" }] }),
        json!({ "executorProfiles": [{ "name": "bad_model", "description": "x", "providerId": "openai", "modelId": "gpt-5\nmini", "reasoning": "low" }] }),
        json!({ "executorProfiles": [], "defaultExecutorProfile": "missing" }),
        json!({ "executorProfiles": [], "disabledToolIdentifiers": ["shell"] }),
    ] {
        let resp = app
            .send(json_req(
                Method::PATCH,
                "/api/v0/server-settings/tasks",
                bad,
            ))
            .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(resp).await["error"]["code"],
            "invalid_task_settings"
        );
    }

    // 3. Provider / model / reasoning verification errors -> 400 + zero dirty write
    let bad_provider = app
        .send(json_req(
            Method::PATCH,
            "/api/v0/server-settings/tasks",
            json!({
                "executorProfiles": [{
                    "name": "badp",
                    "description": "Unconnected",
                    "providerId": "disabled-prov",
                    "modelId": "any",
                    "reasoning": "low"
                }]
            }),
        ))
        .await;
    assert_eq!(bad_provider.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_provider).await["error"]["code"],
        "provider_not_connected"
    );

    let bad_model = app
        .send(json_req(
            Method::PATCH,
            "/api/v0/server-settings/tasks",
            json!({
                "executorProfiles": [{
                    "name": "badm",
                    "description": "Missing model",
                    "providerId": "openai",
                    "modelId": "gpt-99-nonexistent",
                    "reasoning": "low"
                }]
            }),
        ))
        .await;
    assert_eq!(bad_model.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_model).await["error"]["code"],
        "model_not_in_catalog"
    );

    let bad_reasoning = app
        .send(json_req(
            Method::PATCH,
            "/api/v0/server-settings/tasks",
            json!({
                "executorProfiles": [
                    {
                        "name": "good",
                        "description": "Valid first",
                        "providerId": "openai",
                        "modelId": "gpt-5-mini",
                        "reasoning": "low"
                    },
                    {
                        "name": "badr",
                        "description": "Unsupported reasoning",
                        "providerId": "openai",
                        "modelId": "gpt-5-mini",
                        "reasoning": "xhigh"
                    }
                ]
            }),
        ))
        .await;
    assert_eq!(bad_reasoning.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_reasoning).await["error"]["code"],
        "invalid_reasoning_level"
    );

    // Verify zero dirty write occurred on any failed PATCH
    let after_fail = response_json(
        app.send(
            Request::builder()
                .uri("/api/v0/server-settings/tasks")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(after_fail, json!({ "executorProfiles": [] }));

    // 4. Valid profile-only PATCH succeeds, preserves legacy `activity_digests`, and does NOT bump Epoch
    let save_profiles = app
        .send(json_req(
            Method::PATCH,
            "/api/v0/server-settings/tasks",
            json!({
                "executorProfiles": [
                    {
                        "name": "quick",
                        "description": "  Fast bounded tasks  ",
                        "providerId": "openai",
                        "modelId": "gpt-5-mini",
                        "reasoning": "low"
                    },
                    {
                        "name": "deep",
                        "description": "Complex analysis",
                        "providerId": "anthropic",
                        "modelId": "claude-sonnet-4-5",
                        "reasoning": "high",
                        "contextWindowLimit": 64000,
                        "compactionThresholdPercent": 80
                    }
                ],
                "defaultExecutorProfile": "quick"
            }),
        ))
        .await;
    assert_eq!(save_profiles.status(), StatusCode::OK);
    let saved_json = response_json(save_profiles).await;
    assert_eq!(saved_json["executorProfiles"].as_array().unwrap().len(), 2);
    assert_eq!(
        saved_json["executorProfiles"][0]["description"],
        "Fast bounded tasks"
    );
    assert_eq!(saved_json["defaultExecutorProfile"], "quick");

    // Legacy key preserved in JSONB
    let raw_db: Value =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'tasks'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(raw_db["activity_digests"]["ch:1"]["summary"], "kept");

    // Epoch NOT bumped when only profiles changed
    let (epoch_after_profiles, snap_after_profiles): (i32, Value) = sqlx::query_as(
        "SELECT compaction_epoch, prompt_snapshot FROM context_sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(epoch_after_profiles, 1);
    assert!(snap_after_profiles.get("prefixFreeze").is_some());

    // 5. Updating disabledToolIdentifiers & graphicalAvailable bumps Epoch and strips prefixFreeze
    let save_tools = app
        .send(json_req(
            Method::PATCH,
            "/api/v0/server-settings/tasks",
            json!({
                "executorProfiles": saved_json["executorProfiles"],
                "defaultExecutorProfile": "quick",
                "graphicalAvailable": false,
                "disabledToolIdentifiers": ["RECALL_MEMORY", "SHELL"]
            }),
        ))
        .await;
    assert_eq!(save_tools.status(), StatusCode::OK);

    let (epoch_after_tools, snap_after_tools): (i32, Value) = sqlx::query_as(
        "SELECT compaction_epoch, prompt_snapshot FROM context_sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(epoch_after_tools, 2);
    assert!(snap_after_tools.get("prefixFreeze").is_none());
    assert_eq!(snap_after_tools["compactionSummary"], "keep-me");

    // Verify `settings.tasks.updated` event was logged
    let evt_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE topic = $1")
        .bind(event_topics::SETTINGS_TASKS_UPDATED)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert!(evt_count >= 2);

    // 6. Disabled internal tool `RecallMemory` is blocked with 403 tool_disabled
    let blocked_tool = app
        .send(internal_tool_req(json!({
            "botId": bot_id,
            "channelId": dm_channel_id,
            "toolName": "RecallMemory",
            "arguments": { "query": "anything" }
        })))
        .await;
    assert_eq!(blocked_tool.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(blocked_tool).await["error"]["code"],
        "tool_disabled"
    );

    // 7. Task dispatch with `graphicalAvailable == false` rejects `computerUse` with 409
    let blocked_gui = app
        .send(internal_tool_req(json!({
            "botId": bot_id,
            "channelId": dm_channel_id,
            "toolName": "Task",
            "arguments": {
                "subagentType": "computerUse",
                "prompt": "Open browser"
            }
        })))
        .await;
    assert_eq!(blocked_gui.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(blocked_gui).await["error"]["code"],
        "graphical_worker_unavailable"
    );

    // 8. Task dispatch with unknown explicit `executorProfile` -> 400 invalid_executor_profile
    let bad_ep = app
        .send(internal_tool_req(json!({
            "botId": bot_id,
            "channelId": dm_channel_id,
            "toolName": "Task",
            "arguments": {
                "subagentType": "executor",
                "executorProfile": "does_not_exist",
                "prompt": "Run task"
            }
        })))
        .await;
    assert_eq!(bad_ep.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_ep).await["error"]["code"],
        "invalid_executor_profile"
    );

    // 9. Task dispatch with no profile -> auto-selects default profile ("quick") and persists snapshot
    let default_task = app
        .send(internal_tool_req(json!({
            "botId": bot_id,
            "channelId": dm_channel_id,
            "toolName": "Task",
            "arguments": {
                "subagentType": "executor",
                "prompt": "Summarize files"
            }
        })))
        .await;
    assert_eq!(default_task.status(), StatusCode::OK);
    let default_body = response_json(default_task).await;
    let default_sub_id = Uuid::parse_str(default_body["subagent"]["id"].as_str().unwrap()).unwrap();
    let sub_repo = Spec005GroupRepo::new(app.pool.clone());
    let default_sub = sub_repo
        .get_subagent(default_sub_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(default_sub.executor_profile.as_deref(), Some("quick"));
    assert_eq!(default_sub.inference_provider.as_deref(), Some("openai"));
    assert_eq!(default_sub.model.as_deref(), Some("gpt-5-mini"));
    assert_eq!(default_sub.inference_reasoning.as_deref(), Some("low"));

    // 10. Task dispatch with `model: "deep"` resolves "deep" profile on anthropic
    let named_task = app
        .send(internal_tool_req(json!({
            "botId": bot_id,
            "channelId": dm_channel_id,
            "toolName": "Task",
            "arguments": {
                "subagentType": "knowledgeWork",
                "model": "deep",
                "prompt": "Deep audit"
            }
        })))
        .await;
    assert_eq!(named_task.status(), StatusCode::OK);
    let named_body = response_json(named_task).await;
    let named_sub_id = Uuid::parse_str(named_body["subagent"]["id"].as_str().unwrap()).unwrap();
    let named_sub = sub_repo.get_subagent(named_sub_id).await.unwrap().unwrap();
    assert_eq!(named_sub.executor_profile.as_deref(), Some("deep"));
    assert_eq!(named_sub.inference_provider.as_deref(), Some("anthropic"));
    assert_eq!(named_sub.model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(named_sub.inference_reasoning.as_deref(), Some("high"));
}

#[tokio::test]
async fn enterprise_task_settings_redacts_profiles_blocks_model_writes_and_allows_non_model_flags()
{
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());

    let app = TestApp::new_enterprise("ent-tasks", Some(pem)).await;

    let ctx = HubProxyContext {
        enterprise_id: "ent-tasks".to_owned(),
        member_id: "emp-42".to_owned(),
        session_id: "sess-42".to_owned(),
        auth_version: None,
        member_type: None,
        trace_id: None,
        issued_at: Utc::now().to_rfc3339(),
        username: Some("emp-42".to_owned()),
        display_name: None,
        email: None,
        client_type: None,
    };
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let ent_req = |method: Method, uri: &str, body: Option<Value>| {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER)
            .header("x-botseat-hub-context", &ctx_b64)
            .header("x-botseat-hub-signature", &sig_b64);
        if body.is_some() {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        b.body(match body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        })
        .unwrap()
    };

    // Even if DB contains legacy executor profiles, enterprise GET strips them
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, version, updated_at)
        VALUES (
            'tasks',
            '{"executorProfiles":[{"name":"secret","description":"Leaked","providerId":"openai","modelId":"gpt-5","reasoning":"low"}],"defaultExecutorProfile":"secret","graphicalAvailable":false,"disabledToolIdentifiers":["SHELL"]}'::jsonb,
            1,
            now()
        )
        ON CONFLICT (namespace) DO UPDATE SET value = EXCLUDED.value
        "#,
    )
    .execute(&app.pool)
    .await
    .unwrap();

    let get_resp = app
        .send(ent_req(Method::GET, "/api/v0/server-settings/tasks", None))
        .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let view = response_json(get_resp).await;
    assert_eq!(view["executorProfiles"], json!([]));
    assert!(view.get("defaultExecutorProfile").is_none());
    assert_eq!(view["graphicalAvailable"], false);
    assert_eq!(view["disabledToolIdentifiers"], json!(["SHELL"]));

    // Writing profiles / default profile / executorProfiles-only -> 403 enterprise_model_managed_by_hub
    for forbidden_body in [
        json!({
            "executorProfiles": [{
                "name": "quick",
                "description": "Fast",
                "providerId": "openai",
                "modelId": "gpt-5-mini",
                "reasoning": "low"
            }]
        }),
        json!({
            "executorProfiles": [],
            "defaultExecutorProfile": "quick",
            "graphicalAvailable": true
        }),
        json!({ "executorProfiles": [] }),
    ] {
        let resp = app
            .send(ent_req(
                Method::PATCH,
                "/api/v0/server-settings/tasks",
                Some(forbidden_body),
            ))
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response_json(resp).await["error"]["code"],
            "enterprise_model_managed_by_hub"
        );
    }

    // Writing ONLY non-model fields succeeds and returns sanitized view
    let ok_patch = app
        .send(ent_req(
            Method::PATCH,
            "/api/v0/server-settings/tasks",
            Some(json!({
                "executorProfiles": [],
                "graphicalAvailable": true,
                "disabledToolIdentifiers": ["BROWSER_CLICK", "OPENAI_COMPUTER_USE"]
            })),
        ))
        .await;
    assert_eq!(ok_patch.status(), StatusCode::OK);
    let ok_json = response_json(ok_patch).await;
    assert_eq!(ok_json["executorProfiles"], json!([]));
    assert!(ok_json.get("defaultExecutorProfile").is_none());
    assert_eq!(ok_json["graphicalAvailable"], true);
    assert_eq!(
        ok_json["disabledToolIdentifiers"],
        json!(["BROWSER_CLICK", "OPENAI_COMPUTER_USE"])
    );

    // Enterprise Task dispatch rejects both `model` and `executorProfile` with 403
    let bot_resp = response_json(
        app.send(ent_req(
            Method::POST,
            "/api/v0/bots",
            Some(json!({ "name": "EntBot" })),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_resp["dmChannelId"].as_str().unwrap()).unwrap();
    // Confirm bot is enterprise
    let space_type: String = sqlx::query_scalar("SELECT space_type FROM bots WHERE id = $1")
        .bind(bot_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(space_type, SpaceType::Enterprise.as_str());

    for extra_arg in [
        json!({ "subagentType": "executor", "model": "gpt-5", "prompt": "hi" }),
        json!({ "subagentType": "executor", "executorProfile": "quick", "prompt": "hi" }),
    ] {
        let resp = app
            .send(internal_tool_req(json!({
                "botId": bot_id,
                "channelId": dm_id,
                "toolName": "Task",
                "arguments": extra_arg
            })))
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response_json(resp).await["error"]["code"],
            "enterprise_model_managed_by_hub"
        );
    }
}
