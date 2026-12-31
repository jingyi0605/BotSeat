//! Worker-side unit/integration tests for Hub Spec 014 / Outer Spec 024 (Tasks 4.2 & 4.3):
//! - Tier 3 placement and primary-bot gating of project collaboration tools (`ProjectSpaceListSeats`,
//!   `ProjectSpaceAssignTask`, `ProjectSpaceSubmitDeliverable`, `ProjectSpaceReviewDeliverable`)
//! - Static enterprise project guidance in Layer 0 without personal-space leakage
//! - `x-botseat-project-id`, `x-botseat-bot-id`, and `x-botseat-instance-id` header propagation
//!   on Hub model authorization and model gateway requests

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use axum::extract::State as AxumState;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::routing::any;
use axum::{Json, Router};
use botseat_core::enums::ChannelKind;
use botseat_core::ids::new_uuid_v7;
use botseat_core::tool_contracts::ToolContractRegistry;
use botseat_worker::agent_loop::{AgentTurnMessage, ModelTurnInput};
use botseat_worker::spec005::{
    InternalToolTurnContext, build_internal_tool_plan, render_platform_tool_guidance,
};
use botseat_worker::{RoutedModelRuntime, RoutedModelRuntimeConfig, TurnModelContext};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[test]
fn project_tools_stay_tier3_enterprise_primary_only_and_guidance_is_static() {
    let project_tools = [
        "ProjectSpaceListSeats",
        "ProjectSpaceAssignTask",
        "ProjectSpaceSubmitDeliverable",
        "ProjectSpaceReviewDeliverable",
        "ProjectSpaceListKnowledge",
        "ProjectSpaceReadKnowledge",
    ];

    let base_ctx = InternalToolTurnContext {
        bot_id: new_uuid_v7(),
        is_primary_bot: true,
        is_enterprise: true,
        run_id: Some(new_uuid_v7()),
        channel_id: Some(new_uuid_v7()),
        channel_kind: Some(ChannelKind::EnterpriseChannel),
        group_mode: None,
        is_group_coordinator: false,
        run_origin: "enterprise_project".to_owned(),
        is_subagent: false,
        subagent_type: None,
        is_silent_digest: false,
        user_message_id: None,
        project_id: Some("proj-1".to_owned()),
    };

    // 1. Enterprise primary bot: all 4 tools in Tier 3 `enterprise` namespace, NEVER Tier 1/2
    let ent_primary = build_internal_tool_plan(&base_ctx);
    let ent_cat = ent_primary
        .lazy_categories
        .iter()
        .find(|c| c.id == "enterprise")
        .expect("enterprise namespace must exist");
    let ent_names: BTreeSet<&str> = ent_cat.tools.iter().map(|t| t.name.as_str()).collect();
    for tool in project_tools {
        assert!(
            ent_names.contains(tool),
            "enterprise primary bot Tier 3 catalog must include {tool}"
        );
        assert!(
            !ent_primary.direct_tools.iter().any(|t| t.name == tool),
            "{tool} must never leak into Tier 1 direct_tools"
        );
        assert!(
            !ent_primary.tier2_preloaded.iter().any(|t| t.name == tool),
            "{tool} must stay Tier 3, not Tier 2"
        );
    }

    // 2. Enterprise secondary (non-primary) bot: NONE of the 4 project tools exposed
    let mut ent_secondary_ctx = base_ctx.clone();
    ent_secondary_ctx.is_primary_bot = false;
    let ent_secondary = build_internal_tool_plan(&ent_secondary_ctx);
    let sec_all: BTreeSet<String> = ent_secondary
        .all_tools()
        .into_iter()
        .map(|t| t.name)
        .collect();
    for tool in project_tools {
        assert!(
            !sec_all.contains(tool),
            "enterprise non-primary bot must NOT see {tool}"
        );
    }

    // 3. Personal primary bot: NONE of the 4 project tools exposed and no enterprise guidance
    let mut personal_ctx = base_ctx.clone();
    personal_ctx.is_enterprise = false;
    let personal_plan = build_internal_tool_plan(&personal_ctx);
    let personal_all: BTreeSet<String> = personal_plan
        .all_tools()
        .into_iter()
        .map(|t| t.name)
        .collect();
    for tool in project_tools {
        assert!(
            !personal_all.contains(tool),
            "personal bot must NOT see {tool}"
        );
    }
    let personal_guidance = render_platform_tool_guidance(&personal_ctx, false, false);
    assert!(!personal_guidance.contains("## Enterprise Project Space Collaboration"));

    // 4. Enterprise prompt guidance & managed channels skill contain static 5-round convergence rule
    let ent_guidance = render_platform_tool_guidance(&base_ctx, false, false);
    assert!(ent_guidance.contains("## Enterprise Project Space Collaboration"));
    assert!(ent_guidance.contains("5 rounds"));
    assert!(ent_guidance.contains("ProjectSpaceAssignTask"));
    let channels_skill = ToolContractRegistry::global()
        .managed_skill("channels")
        .expect("managed channels skill");
    assert!(channels_skill.content.contains("5 rounds"));
    assert!(channels_skill.content.contains("ProjectSpaceListSeats"));

    // 5. All 4 project tools keep `projectId` optional in inputSchema (inferred in project turns)
    let registry = ToolContractRegistry::global();
    for tool in project_tools {
        let contract = registry
            .contract(tool)
            .unwrap_or_else(|| panic!("missing contract for {tool}"));
        assert!(
            contract.input_schema["properties"]
                .get("projectId")
                .is_some(),
            "{tool} must declare projectId in inputSchema.properties"
        );
        let req_list = contract
            .input_schema
            .get("required")
            .and_then(Value::as_array);
        assert!(
            req_list.is_none_or(|arr| !arr.iter().any(|v| v.as_str() == Some("projectId"))),
            "{tool} must NOT list projectId in inputSchema.required"
        );
    }
}

type CapturedRequest = (String, BTreeMap<String, String>, Value);

#[derive(Default)]
struct GatewayCapture {
    requests: Mutex<Vec<CapturedRequest>>,
}

async fn mock_gateway_handler(
    AxumState(cap): AxumState<Arc<GatewayCapture>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body_bytes: axum::body::Bytes,
) -> (StatusCode, axum::response::Response) {
    use axum::response::IntoResponse;

    let mut hdrs = BTreeMap::new();
    for (k, v) in &headers {
        if let Ok(s) = v.to_str() {
            hdrs.insert(k.as_str().to_ascii_lowercase(), s.to_owned());
        }
    }
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    let path = uri.path().to_owned();
    cap.requests
        .lock()
        .unwrap()
        .push((format!("{} {}", method.as_str(), path), hdrs, body));

    if path == "/api/v1/models/authorize-invocation" {
        return (
            StatusCode::OK,
            Json(json!({
                "executionLease": "lease-proj-test",
                "invocationToken": "inv-tok-test"
            }))
            .into_response(),
        );
    }

    if path.ends_with("/chat/completions") {
        let sse = concat!(
            "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}\n\n",
            "data: [DONE]\n\n"
        );
        return (
            StatusCode::OK,
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap(),
        );
    }

    (StatusCode::NOT_FOUND, StatusCode::NOT_FOUND.into_response())
}

#[tokio::test]
async fn enterprise_model_provider_forwards_project_id_bot_id_and_instance_id_headers() {
    let cap = Arc::new(GatewayCapture::default());
    let router = Router::new()
        .fallback(any(mock_gateway_handler))
        .with_state(Arc::clone(&cap));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(200))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")
        .unwrap();
    let runtime = Arc::new(
        RoutedModelRuntime::new(
            pool,
            RoutedModelRuntimeConfig {
                is_enterprise: true,
                space_id: "ent-spec024".to_owned(),
                enterprise_id: Some("ent-spec024".to_owned()),
                hub_url: Some(format!("http://{addr}")),
                hub_instance_token: Some("inst-tok".to_owned()),
                auth_secret: b"test-secret-key-32-bytes-minimum!".to_vec(),
                pi_bridge_socket_path: None,
                pi_bridge_lease_provider: None,
            },
        )
        .with_instance_id(Some("inst-alpha".to_owned())),
    );

    let bot_id = new_uuid_v7();
    let project_id = "01944444-4444-7444-8444-444444444444";
    let provider = runtime.provider_for_turn(TurnModelContext {
        owner_user_id: "member-alice".to_owned(),
        bot_id: Some(bot_id),
        run_id: Some(new_uuid_v7()),
        subagent_id: None,
        capability: "chat".to_owned(),
        run_origin: Some("enterprise_project".to_owned()),
        has_routine_origin: false,
        provider_override: None,
        model_override: None,
        reasoning_override: None,
        voice_stream: None,
        preview_publisher: None,
        cache_hints: None,
        project_id: Some(project_id.to_owned()),
    });

    let out = provider
        .next_turn(&ModelTurnInput {
            messages: vec![AgentTurnMessage::new("user", "hello project")],
            available_tools: Vec::new(),
            max_output_tokens: Some(64),
        })
        .await
        .expect("enterprise model turn should succeed");
    assert_eq!(out.assistant_text.as_deref(), Some("done"));

    let reqs = cap.requests.lock().unwrap();
    let auth_req = reqs
        .iter()
        .find(|(ep, _, _)| ep == "POST /api/v1/models/authorize-invocation")
        .expect("authorize-invocation recorded");
    assert_eq!(
        auth_req.1.get("x-botseat-project-id").map(String::as_str),
        Some(project_id)
    );
    assert_eq!(
        auth_req.1.get("x-botseat-bot-id").map(String::as_str),
        Some(bot_id.to_string().as_str())
    );
    assert_eq!(
        auth_req.1.get("x-botseat-instance-id").map(String::as_str),
        Some("inst-alpha")
    );

    let gw_req = reqs
        .iter()
        .find(|(ep, _, _)| ep.ends_with("/chat/completions"))
        .expect("gateway chat/completions recorded");
    assert_eq!(
        gw_req.1.get("x-botseat-project-id").map(String::as_str),
        Some(project_id)
    );
    assert_eq!(
        gw_req.1.get("x-botseat-bot-id").map(String::as_str),
        Some(bot_id.to_string().as_str())
    );
    assert_eq!(
        gw_req.1.get("x-botseat-instance-id").map(String::as_str),
        Some("inst-alpha")
    );

    handle.abort();
}
