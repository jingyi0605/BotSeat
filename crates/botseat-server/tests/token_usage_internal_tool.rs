//! Real PG17 E2E tests for the Primary Bot `GetTokenUsage` internal tool:
//! 1. Personal space: returns 4-dimensional conserved usage details (resolving owner's configured
//!    timezone automatically when `tzOffsetMinutes` is omitted, and honoring explicit offsets).
//! 2. Access control: only the primary bot may call `GetTokenUsage`; secondary bots get
//!    `403 primary_bot_required` and subagents are refused.
//! 3. Enterprise space: queries Hub `/api/v1/me/token-usage` and returns ONLY the strict 8-field
//!    read-only whitelist (plus `ok: true`), never leaking provider, model, cost, budget, or peer data.

mod common;

use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use botseat_core::enums::{AccountingStatus, BotStatus, EnterpriseLifecycle, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::model_governance::{
    ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS, PersonalTokenUsageDetailsView,
    verify_four_dimension_conservation,
};
use botseat_core::models::{Bot, ModelUsageRecord};
use botseat_core::{AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind};
use botseat_db::{ModelUsageRepo, Spec005BotRepo};
use chrono::Utc;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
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
async fn primary_bot_get_token_usage_personal_four_dim_timezone_and_access_control() {
    let app = personal_app_no_auth().await;

    // Configure owner timezone to Asia/Shanghai (UTC+8 => +480 minutes)
    let tz_resp = app
        .send(json_req(
            "PATCH",
            "/api/v0/time-zone",
            json!({ "overrideTimeZone": "Asia/Shanghai" }),
        ))
        .await;
    assert_eq!(tz_resp.status(), StatusCode::OK);

    // Create Primary Bot and a Secondary Bot
    let resp_primary = app
        .send(json_req("POST", "/api/v0/bots", json!({ "name": "雪兔" })))
        .await;
    assert_eq!(resp_primary.status(), StatusCode::CREATED);
    let body_primary = response_json(resp_primary).await;
    assert_eq!(body_primary["bot"]["is_primary"], true);
    let primary_bot = Uuid::parse_str(body_primary["bot"]["id"].as_str().unwrap()).unwrap();

    let resp_secondary = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "写作助手" }),
        ))
        .await;
    assert_eq!(resp_secondary.status(), StatusCode::CREATED);
    let body_secondary = response_json(resp_secondary).await;
    assert_eq!(body_secondary["bot"]["is_primary"], false);
    let secondary_bot = Uuid::parse_str(body_secondary["bot"]["id"].as_str().unwrap()).unwrap();

    // Seed real usage records for today across both bots, models, and task types
    let usage_repo = ModelUsageRepo::new(app.pool.clone());
    let space_id = app.state.config.effective_space_id();
    let now = Utc::now();

    let records = [
        ModelUsageRecord {
            id: new_uuid_v7(),
            invocation_id: "inv-primary-chat-1".to_owned(),
            space_mode: SpaceType::Personal,
            space_id: space_id.clone(),
            owner_user_id: "local-owner".to_owned(),
            bot_id: Some(primary_bot),
            ownership_epoch: 0,
            run_id: None,
            subagent_id: None,
            capability: "chat".to_owned(),
            task_kind: "chat".to_owned(),
            runtime_engine: "native".to_owned(),
            adapter_id: None,
            provider_id: "openai".to_owned(),
            model_id: "gpt-5".to_owned(),
            accounting_status: AccountingStatus::Known,
            input_tokens: Some(1_200),
            output_tokens: Some(400),
            cache_read_tokens: Some(300),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(50),
            cost_micros: None,
            reported_to_hub_at: None,
            created_at: now,
        },
        ModelUsageRecord {
            id: new_uuid_v7(),
            invocation_id: "inv-secondary-routine-1".to_owned(),
            space_mode: SpaceType::Personal,
            space_id: space_id.clone(),
            owner_user_id: "local-owner".to_owned(),
            bot_id: Some(secondary_bot),
            ownership_epoch: 0,
            run_id: None,
            subagent_id: None,
            capability: "automation".to_owned(),
            task_kind: "routine".to_owned(),
            runtime_engine: "native".to_owned(),
            adapter_id: None,
            provider_id: "anthropic".to_owned(),
            model_id: "claude-sonnet".to_owned(),
            accounting_status: AccountingStatus::Known,
            input_tokens: Some(800),
            output_tokens: Some(250),
            cache_read_tokens: Some(100),
            cache_write_tokens: Some(20),
            reasoning_tokens: Some(0),
            cost_micros: None,
            reported_to_hub_at: None,
            created_at: now,
        },
        ModelUsageRecord {
            id: new_uuid_v7(),
            invocation_id: "inv-primary-unknown-1".to_owned(),
            space_mode: SpaceType::Personal,
            space_id: space_id.clone(),
            owner_user_id: "local-owner".to_owned(),
            bot_id: Some(primary_bot),
            ownership_epoch: 0,
            run_id: None,
            subagent_id: None,
            capability: "chat".to_owned(),
            task_kind: "chat".to_owned(),
            runtime_engine: "native".to_owned(),
            adapter_id: None,
            provider_id: "openai".to_owned(),
            model_id: "gpt-5".to_owned(),
            accounting_status: AccountingStatus::Unknown,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost_micros: None,
            reported_to_hub_at: None,
            created_at: now,
        },
    ];
    for rec in &records {
        assert!(usage_repo.record_usage_idempotent(rec).await.unwrap());
    }

    // 1. Primary bot calls GetTokenUsage(period="today") without tzOffsetMinutes -> auto-resolves Asia/Shanghai (+480)
    let resp = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": primary_bot,
            "arguments": { "period": "today" }
        })))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["timeZone"], "Asia/Shanghai");
    assert_eq!(body["tzOffsetMinutes"], 480);
    assert_eq!(body["period"], "today");
    assert_eq!(body["granularity"], "hour");
    assert_eq!(body["summary"]["status"], "partial");
    assert_eq!(body["summary"]["invocationCount"], 3);
    assert_eq!(body["summary"]["knownInvocationCount"], 2);
    assert_eq!(body["summary"]["unknownInvocationCount"], 1);
    assert_eq!(body["summary"]["totalTokens"], 2_650);
    assert_eq!(body["summary"]["inputTokens"], 2_000);
    assert_eq!(body["summary"]["outputTokens"], 650);
    assert_eq!(body["summary"]["cacheReadTokens"], 400);
    assert_eq!(body["summary"]["cacheWriteTokens"], 20);
    assert_eq!(body["summary"]["reasoningTokens"], 50);

    // Deserialize into PersonalTokenUsageDetailsView and verify 4-dimensional conservation
    let details: PersonalTokenUsageDetailsView = serde_json::from_value(body.clone())
        .expect("response matches PersonalTokenUsageDetailsView");
    assert!(verify_four_dimension_conservation(&details));
    assert_eq!(details.by_bot.len(), 2);
    assert_eq!(details.by_model.len(), 2);

    // 2. Explicit tzOffsetMinutes overrides owner timezone
    let resp_tz = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": primary_bot,
            "arguments": { "period": "7d", "tzOffsetMinutes": -300 }
        })))
        .await;
    assert_eq!(resp_tz.status(), StatusCode::OK);
    let body_tz = response_json(resp_tz).await;
    assert_eq!(body_tz["ok"], true);
    assert_eq!(body_tz["tzOffsetMinutes"], -300);
    assert!(body_tz.get("timeZone").is_none());
    assert_eq!(body_tz["period"], "7d");

    // 3. Invalid period and invalid tzOffsetMinutes return 400
    let bad_period = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": primary_bot,
            "arguments": { "period": "90d" }
        })))
        .await;
    assert_eq!(bad_period.status(), StatusCode::BAD_REQUEST);

    let bad_tz = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": primary_bot,
            "arguments": { "tzOffsetMinutes": 999 }
        })))
        .await;
    assert_eq!(bad_tz.status(), StatusCode::BAD_REQUEST);

    // 4. Secondary bot is strictly forbidden (`403 primary_bot_required`)
    let secondary_resp = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": secondary_bot,
            "arguments": { "period": "today" }
        })))
        .await;
    assert_eq!(secondary_resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(secondary_resp).await["error"]["code"],
        "primary_bot_required"
    );

    // 5. Subagent is refused by server-side parent-only isolation
    let subagent_resp = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": primary_bot,
            "isSubagent": true,
            "subagentType": "executor",
            "arguments": { "period": "today" }
        })))
        .await;
    assert_eq!(subagent_resp.status(), StatusCode::OK);
    let subagent_body = response_json(subagent_resp).await;
    assert_eq!(subagent_body["ok"], false);
}

#[tokio::test]
async fn primary_bot_get_token_usage_enterprise_returns_strict_hub_whitelist_only() {
    // Mock Enterprise Hub `/api/v1/me/token-usage` returning extra sensitive fields that MUST be stripped
    let hub_router = Router::new().route(
        "/api/v1/me/token-usage",
        get(|| async {
            Json(json!({
                "spaceMode": "enterprise",
                "spaceId": "ent-acme",
                "status": "ready",
                "totalTokens": 98_500,
                "inputTokens": 70_000,
                "outputTokens": 28_500,
                "windowLabel": "today",
                "updatedAt": "2026-12-23T07:30:00Z",
                "providerId": "secret-provider",
                "modelId": "secret-model",
                "costMicros": 999_999,
                "budgetUsd": 500,
                "peerUsage": [{ "memberId": "other-employee", "totalTokens": 12345 }]
            }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_addr = listener.local_addr().unwrap();
    let hub_task = tokio::spawn(async move {
        axum::serve(listener, hub_router).await.unwrap();
    });

    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Disabled,
        sandbox_provider: SandboxProviderKind::None,
        enterprise_id: Some("ent-acme".to_owned()),
        enterprise_name: Some("Acme Corp".to_owned()),
        hub_url: Some(format!("http://{hub_addr}")),
        hub_instance_token: Some("inst-tok".to_owned()),
        has_enterprise_signal: true,
    };
    let app = TestApp::with_config(cfg, tmp).await;

    let now = Utc::now();
    let ent_bot = Bot {
        id: new_uuid_v7(),
        owner_user_id: "emp-alice".to_owned(),
        name: "企业主助".to_owned(),
        title: None,
        description: None,
        instructions: String::new(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: true,
        status: BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: SpaceType::Enterprise,
        enterprise_lifecycle: EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 0,
        environment_mode: "none".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: None,
        notify_level: "all".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };
    let (created_bot, _) = Spec005BotRepo::new(app.pool.clone())
        .create_bot_with_dm(&ent_bot)
        .await
        .expect("create enterprise primary bot");
    assert!(created_bot.is_primary);
    let primary_bot = created_bot.id;

    let resp = app
        .send(internal_tool_req(json!({
            "toolName": "GetTokenUsage",
            "botId": primary_bot,
            "arguments": { "period": "today" }
        })))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    let obj = body.as_object().expect("JSON object");
    assert_eq!(body["ok"], true);
    assert_eq!(body["spaceMode"], "enterprise");
    assert_eq!(body["spaceId"], "ent-acme");
    assert_eq!(body["status"], "ready");
    assert_eq!(body["totalTokens"], 98_500);
    assert_eq!(body["inputTokens"], 70_000);
    assert_eq!(body["outputTokens"], 28_500);
    assert_eq!(body["windowLabel"], "today");

    // Verify ONLY `ok` + the 8 strictly whitelisted enterprise keys exist (zero leakage)
    let mut allowed: BTreeSet<&str> = ENTERPRISE_TOKEN_USAGE_ALLOWED_KEYS.into_iter().collect();
    allowed.insert("ok");
    let actual: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(actual, allowed);

    hub_task.abort();
}
