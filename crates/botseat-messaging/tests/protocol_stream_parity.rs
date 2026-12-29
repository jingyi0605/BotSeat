//! Protocol-level SSE streaming parity tests for all 4 LLM wire protocols (+ 2 subscription
//! variants), Enterprise Hub Fail-Closed gateway, Plan B1 `RoutedLlmGateway` factory + lazy lease,
//! and live `@mariozechner/pi-ai`-backed `services/pi-model-bridge` Unix socket (`FP-060`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::inference::{InferenceApiFormat, ModelErrorCategory, ReasoningLevel};
use botseat_messaging::{
    BridgeLeaseHandle, ChatMessage, EnterpriseHubLease, GatewayRoutingBackend, InferenceRequest,
    InferenceStreamEvent, MessageImage, MessageToolCall, ModelStreamGateway, PiBridgeGateway,
    PiBridgeLeaseProvider, ProviderAuthMaterial, PureRustGateway, RoutedLlmGateway, ToolDefinition,
    generate_dpop_jwk,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn start_mock_server(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn sample_messages() -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            role: "system".to_owned(),
            content: "You are concise.".to_owned(),
            thinking: None,
            thinking_signature: None,
            source_provider: None,
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
        ChatMessage {
            role: "user".to_owned(),
            content: "Say hello".to_owned(),
            thinking: None,
            thinking_signature: None,
            source_provider: None,
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: vec![MessageImage {
                mime_type: "image/png".to_owned(),
                data_base64: "iVBORw0KGgo=".to_owned(),
            }],
        },
        ChatMessage {
            role: "assistant".to_owned(),
            content: String::new(),
            thinking: None,
            thinking_signature: None,
            source_provider: Some("openai".to_owned()),
            tool_call_id: None,
            tool_name: None,
            tool_calls: vec![MessageToolCall {
                id: "call_prev".to_owned(),
                name: "get_weather".to_owned(),
                arguments: "{\"city\":\"BJ\"}".to_owned(),
            }],
            images: Vec::new(),
        },
        ChatMessage {
            role: "tool".to_owned(),
            content: "Sunny 24C".to_owned(),
            thinking: None,
            thinking_signature: None,
            source_provider: None,
            tool_call_id: Some("call_prev".to_owned()),
            tool_name: Some("get_weather".to_owned()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
    ]
}

fn sample_tools() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: "get_weather".to_owned(),
        description: "Get city weather".to_owned(),
        parameters: json!({"type": "object", "properties": {"city": {"type": "string"}}}),
    }]
}

#[tokio::test]
async fn streams_all_four_protocols_with_split_usage_anthropic_budget_and_responses_names() {
    let dpop_attempts = Arc::new(AtomicUsize::new(0));
    let dpop_counter = Arc::clone(&dpop_attempts);

    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers.get("authorization").unwrap(), "Bearer sk-openai");
                assert_eq!(body["stream"], true);
                assert_eq!(body["reasoning_effort"], "high");
                // Verify tool_calls + tool result encoded in request messages
                let msgs = body["messages"].as_array().unwrap();
                assert!(msgs.iter().any(|m| m.get("tool_calls").is_some()));
                assert!(msgs.iter().any(|m| m["role"] == "tool" && m["tool_call_id"] == "call_prev"));
                // P1-1: Real OpenAI split `finish_reason` chunk followed by SEPARATE trailing `usage` chunk (`choices: []`)!
                let sse = concat!(
                    "data: {\"id\":\"cmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think1\"}}]}\n\n",
                    "data: {\"id\":\"cmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                    "data: {\"id\":\"cmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\\\"BJ\\\"}\"}}]}}]}\n\n",
                    "data: {\"id\":\"cmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\n",
                    "data: {\"id\":\"cmpl-1\",\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":8,\"prompt_tokens_details\":{\"cached_tokens\":2},\"completion_tokens_details\":{\"reasoning_tokens\":3}}}\n\n",
                    "data: [DONE]\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/codex/responses",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers.get("chatgpt-account-id").unwrap(), "acct-codex-1");
                assert_eq!(body["reasoning"]["effort"], "medium");
                // P1-1: `response.output_item.added` carries function name; `function_call_arguments.delta` omits `name`!
                let sse = concat!(
                    "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"plan\"}\n\n",
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Codex OK\"}\n\n",
                    "data: {\"type\":\"response.output_item.added\",\"item\":{\"id\":\"fc_item_9\",\"call_id\":\"call_9\",\"type\":\"function_call\",\"name\":\"get_weather\"}}\n\n",
                    "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_item_9\",\"delta\":\"{\\\"city\\\":\\\"SZ\\\"}\"}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":20,\"output_tokens\":10,\"input_tokens_details\":{\"cached_tokens\":4},\"output_tokens_details\":{\"reasoning_tokens\":5}}}}\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/v1/messages",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers.get("anthropic-version").unwrap(), "2023-06-01");
                assert_eq!(headers.get("anthropic-beta").unwrap(), "oauth-2025-04-20");
                assert_eq!(headers.get("authorization").unwrap(), "Bearer oauth-claude");
                assert_eq!(body["thinking"]["type"], "enabled");
                // P1-1: Enforce `max_tokens > thinking.budget_tokens` even when caller passed smaller `max_tokens`!
                let budget = body["thinking"]["budget_tokens"].as_u64().unwrap();
                let max_tok = body["max_tokens"].as_u64().unwrap();
                assert!(max_tok > budget, "max_tokens ({max_tok}) MUST exceed budget_tokens ({budget})");
                let sse = concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":30,\"cache_read_input_tokens\":6,\"cache_creation_input_tokens\":4}}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"claude-think\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Claude OK\"}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"get_weather\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"city\\\":\\\"SH\\\"}\"}}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/v1beta/interactions:createPerUserQuota",
            post(
                move |State(counter): State<Arc<AtomicUsize>>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    assert!(
                        headers
                            .get("authorization")
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .starts_with("DPoP ")
                    );
                    assert!(headers.get("dpop").is_some());
                    // P1-1: Verify Google branch forwards `systemInstruction` and `tools`
                    assert!(body.get("systemInstruction").is_some());
                    assert!(body.get("tools").is_some());
                    if n == 0 {
                        return (
                            StatusCode::UNAUTHORIZED,
                            [("dpop-nonce", "fresh-nonce-xyz")],
                            "{\"error\":\"use_dpop_nonce\"}",
                        )
                            .into_response();
                    }
                    let sse = concat!(
                        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"gem-think\"},{\"text\":\"Gemini Ultra OK\"}]}}]}\n\n",
                        "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":40,\"candidatesTokenCount\":22,\"cachedContentTokenCount\":5,\"thoughtsTokenCount\":7}}\n\n"
                    );
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                },
            ),
        )
        .with_state(dpop_counter);

    let base = start_mock_server(app).await;
    let gw = PureRustGateway::new();

    // 1. OpenAI Completions with split `finish_reason` + trailing `usage` chunk
    let mut s1 = gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-1".to_owned(),
            provider_id: "openai".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions,
            base_url: format!("{base}/v1"),
            model_id: "gpt-5".to_owned(),
            reasoning: Some(ReasoningLevel::High),
            max_tokens: Some(1024),
            messages: sample_messages(),
            tools: sample_tools(),
            auth: ProviderAuthMaterial {
                api_key: Some("sk-openai".to_owned()),
                ..Default::default()
            },
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        })
        .await
        .unwrap();
    let mut ev1 = Vec::new();
    while let Some(item) = s1.next().await {
        ev1.push(item.unwrap());
    }
    assert!(
        ev1.iter().any(
            |e| matches!(e, InferenceStreamEvent::ThinkingDelta { delta } if delta == "think1")
        )
    );
    assert!(
        ev1.iter()
            .any(|e| matches!(e, InferenceStreamEvent::TextDelta { delta } if delta == "Hello "))
    );
    assert!(ev1.iter().any(|e| matches!(e, InferenceStreamEvent::ToolCallDelta { name: Some(n), .. } if n == "get_weather")));
    // Verify usage was NOT lost across split chunks!
    assert!(ev1.iter().any(|e| matches!(
        e,
        InferenceStreamEvent::Done {
            finish_reason: Some(fr),
            usage: Some(u),
            ..
        } if fr == "stop" && u.input_tokens == Some(12) && u.output_tokens == Some(8) && u.reasoning_tokens == Some(3)
    )));

    // 2. OpenAI Codex Responses with `output_item.added` name association
    let mut s2 = gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-2".to_owned(),
            provider_id: "openai-codex".to_owned(),
            api_format: InferenceApiFormat::OpenaiCodexResponses,
            base_url: format!("{base}/codex"),
            model_id: "gpt-5.3-codex".to_owned(),
            reasoning: Some(ReasoningLevel::Medium),
            max_tokens: None,
            messages: sample_messages(),
            tools: sample_tools(),
            auth: ProviderAuthMaterial {
                oauth_access_token: Some("codex-oauth".to_owned()),
                chatgpt_account_id: Some("acct-codex-1".to_owned()),
                ..Default::default()
            },
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        })
        .await
        .unwrap();
    let mut ev2 = Vec::new();
    while let Some(item) = s2.next().await {
        ev2.push(item.unwrap());
    }
    assert!(
        ev2.iter()
            .any(|e| matches!(e, InferenceStreamEvent::TextDelta { delta } if delta == "Codex OK"))
    );
    assert!(ev2.iter().any(|e| matches!(
        e,
        InferenceStreamEvent::ToolCallDelta { id, name: Some(n), arguments_delta }
            if id == "call_9" && n == "get_weather" && arguments_delta.contains("SZ")
    )));
    assert!(ev2.iter().any(|e| matches!(e, InferenceStreamEvent::Done { usage: Some(u), .. } if u.input_tokens == Some(20) && u.output_tokens == Some(10))));

    // 3. Anthropic Messages (caller passes small max_tokens=512 with High thinking -> clamped > budget!)
    let mut s3 = gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-3".to_owned(),
            provider_id: "claude-code".to_owned(),
            api_format: InferenceApiFormat::AnthropicMessages,
            base_url: base.clone(),
            model_id: "claude-sonnet-4-5".to_owned(),
            reasoning: Some(ReasoningLevel::High),
            max_tokens: Some(512),
            messages: sample_messages(),
            tools: sample_tools(),
            auth: ProviderAuthMaterial {
                oauth_access_token: Some("oauth-claude".to_owned()),
                ..Default::default()
            },
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        })
        .await
        .unwrap();
    let mut ev3 = Vec::new();
    while let Some(item) = s3.next().await {
        ev3.push(item.unwrap());
    }
    assert!(ev3.iter().any(
        |e| matches!(e, InferenceStreamEvent::ThinkingDelta { delta } if delta == "claude-think")
    ));
    assert!(
        ev3.iter().any(
            |e| matches!(e, InferenceStreamEvent::TextDelta { delta } if delta == "Claude OK")
        )
    );
    assert!(ev3.iter().any(|e| matches!(
        e,
        InferenceStreamEvent::Done { usage: Some(u), .. }
            if u.input_tokens == Some(30) && u.output_tokens == Some(15) && u.cache_read_tokens == Some(6) && u.cache_write_tokens == Some(4)
    )));

    // 4. Google Interactions (RFC 9449 DPoP + `use_dpop_nonce` retry + systemInstruction + tools)
    let dpop = generate_dpop_jwk().unwrap();
    let mut s4 = gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-4".to_owned(),
            provider_id: "google-ai-ultra".to_owned(),
            api_format: InferenceApiFormat::GoogleInteractions,
            base_url: base.clone(),
            model_id: "gemini-4-neon".to_owned(),
            reasoning: Some(ReasoningLevel::Medium),
            max_tokens: None,
            messages: sample_messages(),
            tools: sample_tools(),
            auth: ProviderAuthMaterial {
                oauth_access_token: Some("ya29.ultra".to_owned()),
                dpop_key: Some(dpop),
                ..Default::default()
            },
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        })
        .await
        .unwrap();
    let mut ev4 = Vec::new();
    while let Some(item) = s4.next().await {
        ev4.push(item.unwrap());
    }
    assert_eq!(dpop_attempts.load(Ordering::SeqCst), 2);
    assert!(ev4.iter().any(
        |e| matches!(e, InferenceStreamEvent::ThinkingDelta { delta } if delta == "gem-think")
    ));
    assert!(ev4.iter().any(
        |e| matches!(e, InferenceStreamEvent::TextDelta { delta } if delta == "Gemini Ultra OK")
    ));
    assert!(ev4.iter().any(|e| matches!(e, InferenceStreamEvent::Done { usage: Some(u), .. } if u.input_tokens == Some(40) && u.output_tokens == Some(22) && u.reasoning_tokens == Some(7))));
}

#[tokio::test]
async fn classifies_429_vs_402_and_enterprise_hub_fail_closed() {
    let app = Router::new()
        .route(
            "/rl/chat/completions",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "17")],
                    "{\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"slow down sk-leak-secret\"}}",
                )
            }),
        )
        .route(
            "/quota/chat/completions",
            post(|| async {
                (
                    StatusCode::PAYMENT_REQUIRED,
                    "{\"error\":{\"code\":\"insufficient_quota\",\"message\":\"out of credits\"}}",
                )
            }),
        )
        .route(
            "/hub/v1/chat/completions",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers.get("x-hub-execution-lease").unwrap(), "lease-abc");
                assert_eq!(headers.get("x-botseat-capability-slot").unwrap(), "chat");
                assert_eq!(headers.get("x-botseat-enterprise-id").unwrap(), "ent-9");
                assert_eq!(headers.get("x-botseat-member-id").unwrap(), "mem-1");
                for (k, _) in headers.iter() {
                    assert!(!k.as_str().starts_with("x-outcomego-"));
                }
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hub OK\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n";
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        );

    let base = start_mock_server(app).await;
    let gw = PureRustGateway::new();

    let err429 = match gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-429".to_owned(),
            provider_id: "openai".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions,
            base_url: format!("{base}/rl"),
            model_id: "gpt-5".to_owned(),
            reasoning: None,
            max_tokens: None,
            messages: sample_messages(),
            tools: Vec::new(),
            auth: ProviderAuthMaterial {
                api_key: Some("sk-leak-secret".to_owned()),
                ..Default::default()
            },
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        })
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("expected 429 error"),
    };
    assert_eq!(
        err429.classification.category,
        ModelErrorCategory::RateLimited
    );
    assert_eq!(err429.classification.retry_after_secs, Some(17));
    assert!(!err429.message.contains("sk-leak-secret"));
    assert!(err429.message.contains("[redacted]"));

    let err402 = match gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-402".to_owned(),
            provider_id: "openai".to_owned(),
            api_format: InferenceApiFormat::OpenaiCompletions,
            base_url: format!("{base}/quota"),
            model_id: "gpt-5".to_owned(),
            reasoning: None,
            max_tokens: None,
            messages: sample_messages(),
            tools: Vec::new(),
            auth: ProviderAuthMaterial::default(),
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        })
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("expected 402 error"),
    };
    assert_eq!(
        err402.classification.category,
        ModelErrorCategory::AccountQuotaExhausted
    );
    assert!(!err402.classification.allow_bounded_transient_retry);

    let lease = EnterpriseHubLease {
        gateway_url: format!("{base}/hub"),
        execution_lease: "lease-abc".to_owned(),
        invocation_token: Some("hub-tok".to_owned()),
        invocation_id: "inv-hub-1".to_owned(),
        capability_slot: "chat".to_owned(),
        enterprise_id: "ent-9".to_owned(),
        member_id: "mem-1".to_owned(),
    };
    let mut hub_stream = gw
        .stream_enterprise_hub(&lease, None, &sample_messages(), None)
        .await
        .unwrap();
    let mut got_hub = String::new();
    while let Some(ev) = hub_stream.next().await {
        if let InferenceStreamEvent::TextDelta { delta } = ev.unwrap() {
            got_hub.push_str(&delta);
        }
    }
    assert_eq!(got_hub, "Hub OK");

    let bad_lease = EnterpriseHubLease {
        gateway_url: "http://127.0.0.1:1".to_owned(),
        ..lease
    };
    let hub_err = match gw
        .stream_enterprise_hub(&bad_lease, None, &sample_messages(), None)
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("expected fail-closed hub_unreachable"),
    };
    assert_eq!(
        hub_err.classification.category,
        ModelErrorCategory::HubUnreachable
    );
}

struct CountingLeaseHandle(PathBuf);
impl BridgeLeaseHandle for CountingLeaseHandle {
    fn socket_path(&self) -> &Path {
        &self.0
    }
}

struct CountingLeaseProvider {
    socket_path: PathBuf,
    acquires: Arc<AtomicUsize>,
}

#[async_trait]
impl PiBridgeLeaseProvider for CountingLeaseProvider {
    async fn acquire_lease(&self) -> Result<Box<dyn BridgeLeaseHandle>, String> {
        self.acquires.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(CountingLeaseHandle(self.socket_path.clone())))
    }
}

#[cfg(unix)]
#[tokio::test]
async fn live_pi_ai_bridge_all_four_protocols_routed_gateway_and_enterprise_zero_start() {
    let tmp = tempfile::tempdir().unwrap();
    let bridge_script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../services/pi-model-bridge/index.ts");
    assert!(bridge_script.is_file(), "bridge script must exist");

    // P1-9: NEVER silently skip when `bun` is unavailable — hard assert!
    let bun_ok = std::process::Command::new("bun")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    assert!(
        bun_ok,
        "bun runtime MUST be installed to run pi-model-bridge parity tests"
    );

    // 1. Enterprise RoutedLlmGateway & PiBridgeGateway NEVER acquire lease or spawn bridge
    let ent_acquires = Arc::new(AtomicUsize::new(0));
    let ent_sock = tmp.path().join("ent-pi-bridge.sock");
    let ent_bridge = Arc::new(
        PiBridgeGateway::new(ent_sock.clone(), true).with_lease_provider(Arc::new(
            CountingLeaseProvider {
                socket_path: ent_sock.clone(),
                acquires: Arc::clone(&ent_acquires),
            },
        )),
    );
    let ent_routed = RoutedLlmGateway::for_space(
        true,
        Arc::new(PureRustGateway::new()),
        Some(Arc::clone(&ent_bridge)),
    );
    assert!(ent_routed.is_enterprise());
    assert!(!ent_routed.has_pi_bridge());
    assert_eq!(ent_acquires.load(Ordering::SeqCst), 0);
    let ent_err = ent_bridge.health_check().await.unwrap_err();
    assert_eq!(
        ent_err.classification.category,
        ModelErrorCategory::CapabilityDisabled
    );
    assert_eq!(ent_acquires.load(Ordering::SeqCst), 0);
    assert!(!ent_sock.exists());

    // 2. Mock upstream serving ALL 4 protocols consumed by real `@mariozechner/pi-ai` inside `pi-model-bridge`
    let app = Router::new()
        .route(
            "/openai/v1/chat/completions",
            post(|| async {
                // Split `finish_reason` + trailing `usage` chunk!
                let sse = concat!(
                    "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"PiAI OpenAI Chat\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\n",
                    "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o\",\"choices\":[],\"usage\":{\"prompt_tokens\":14,\"completion_tokens\":6,\"total_tokens\":20}}\n\n",
                    "data: [DONE]\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/openai-resp/v1/responses",
            post(|| async {
                let sse = concat!(
                    "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"status\":\"in_progress\",\"content\":[]}}\n\n",
                    "event: response.content_part.added\ndata: {\"type\":\"response.content_part.added\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"part\":{\"type\":\"output_text\",\"text\":\"\",\"annotations\":[]}}\n\n",
                    "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"PiAI Responses\"}\n\n",
                    "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"PiAI Responses\",\"annotations\":[]}]}],\"usage\":{\"input_tokens\":18,\"output_tokens\":7,\"total_tokens\":25}}}\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/anthropic/v1/messages",
            post(|Json(body): Json<Value>| async move {
                // Verify Anthropic `max_tokens > budget_tokens` enforced through pi-ai bridge
                if let Some(budget) = body.pointer("/thinking/budget_tokens").and_then(Value::as_u64) {
                    let max_tok = body["max_tokens"].as_u64().unwrap();
                    assert!(max_tok > budget);
                }
                let sse = concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":25,\"output_tokens\":1,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":0}}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"PiAI Anthropic\"}}\n\n",
                    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":9}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/google/models/{model_action}",
            post(|Json(body): Json<Value>| async move {
                assert!(body.get("systemInstruction").is_some());
                let sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"PiAI Google\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":33,\"candidatesTokenCount\":11,\"totalTokenCount\":44}}\n\n";
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        .route(
            "/google-ultra/v1beta/interactions:createPerUserQuota",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer ya29.bridge-ultra-token")
                );
                assert!(
                    headers.get("dpop").is_none(),
                    "google-interactions model calls must use Bearer auth without DPoP header"
                );
                assert_eq!(body["model"], "gemini-4-hydrogen");
                assert_eq!(body["store"], false);
                assert_eq!(body["stream"], true);
                assert_eq!(body["input"][0]["type"], "user_input");
                let sse = concat!(
                    "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"model_output\"}}\n\n",
                    "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"text\",\"text\":\"PiAI Google Ultra\"}}\n\n",
                    "data: {\"event_type\":\"step.stop\",\"index\":0}\n\n",
                    "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"inter_1\",\"status\":\"completed\",\"usage\":{\"total_input_tokens\":41,\"total_output_tokens\":12,\"total_tokens\":53}}}\n\n",
                    "data: [DONE]\n\n"
                );
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        );
    let mock_base = start_mock_server(app).await;

    let sock_path = tmp.path().join("pi-bridge.sock");
    let mut child = tokio::process::Command::new("bun")
        .arg("run")
        .arg(&bridge_script)
        .env("BOTSEAT_PI_BRIDGE_SOCKET", &sock_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn bun pi-model-bridge");

    let mut ready = false;
    for _ in 0..120 {
        if tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "pi-model-bridge Unix socket failed to open");

    let lease_acquires = Arc::new(AtomicUsize::new(0));
    let bridge_gw = Arc::new(
        PiBridgeGateway::new(sock_path.clone(), false).with_lease_provider(Arc::new(
            CountingLeaseProvider {
                socket_path: sock_path.clone(),
                acquires: Arc::clone(&lease_acquires),
            },
        )),
    );
    let routed = RoutedLlmGateway::for_space(
        false,
        Arc::new(PureRustGateway::new()),
        Some(Arc::clone(&bridge_gw)),
    );

    let health = bridge_gw.health_check().await.unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["piAi"], true);

    // Built-in pi-ai catalog check (openai returns real pi-ai models; google-ai-ultra returns plan catalog)
    let openai_catalog = bridge_gw
        .list_models(
            "openai",
            InferenceApiFormat::OpenaiResponses,
            "https://api.openai.com/v1",
            &ProviderAuthMaterial::default(),
        )
        .await
        .unwrap();
    assert!(
        !openai_catalog.is_empty(),
        "pi-ai must return built-in openai models"
    );

    let ultra_models = bridge_gw
        .list_models(
            "google-ai-ultra",
            InferenceApiFormat::GoogleInteractions,
            "https://generativelanguage.googleapis.com",
            &ProviderAuthMaterial::default(),
        )
        .await
        .unwrap();
    assert!(ultra_models.len() >= 4);
    assert_eq!(ultra_models[0].id, "gemini-4-hydrogen");

    // Verify all 5 protocols (including Google AI Ultra `google-interactions`) stream through real
    // `@earendil-works/pi-ai` inside `pi-model-bridge`!
    let cases = [
        (
            "openai",
            InferenceApiFormat::OpenaiCompletions,
            format!("{mock_base}/openai/v1"),
            "gpt-4o",
            "PiAI OpenAI Chat",
            14,
            6,
        ),
        (
            "openai",
            InferenceApiFormat::OpenaiResponses,
            format!("{mock_base}/openai-resp/v1"),
            "gpt-5",
            "PiAI Responses",
            18,
            7,
        ),
        (
            "anthropic",
            InferenceApiFormat::AnthropicMessages,
            format!("{mock_base}/anthropic"),
            "claude-sonnet-4-5",
            "PiAI Anthropic",
            25,
            9,
        ),
        (
            "google",
            InferenceApiFormat::GoogleGenerativeAi,
            format!("{mock_base}/google"),
            "gemini-2.5-flash",
            "PiAI Google",
            33,
            11,
        ),
        (
            "google-ai-ultra",
            InferenceApiFormat::GoogleInteractions,
            format!("{mock_base}/google-ultra"),
            "gemini-4-hydrogen",
            "PiAI Google Ultra",
            41,
            12,
        ),
    ];

    for (prov, api, base_url, model_id, expected_text, exp_in, exp_out) in cases {
        let auth = if prov == "google-ai-ultra" {
            ProviderAuthMaterial {
                oauth_access_token: Some("ya29.bridge-ultra-token".to_owned()),
                ..Default::default()
            }
        } else {
            ProviderAuthMaterial {
                api_key: Some("sk-bridge-test".to_owned()),
                ..Default::default()
            }
        };
        let req = InferenceRequest {
            invocation_id: format!("inv-bridge-{prov}-{}", api.as_str()),
            provider_id: prov.to_owned(),
            api_format: api,
            base_url,
            model_id: model_id.to_owned(),
            reasoning: None,
            max_tokens: Some(1024),
            messages: vec![
                ChatMessage {
                    role: "system".to_owned(),
                    content: "Be concise".to_owned(),
                    thinking: None,
                    thinking_signature: None,
                    source_provider: None,
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: Vec::new(),
                    images: Vec::new(),
                },
                ChatMessage {
                    role: "user".to_owned(),
                    content: "Hi".to_owned(),
                    thinking: None,
                    thinking_signature: None,
                    source_provider: None,
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: Vec::new(),
                    images: Vec::new(),
                },
            ],
            tools: Vec::new(),
            auth,
            extra_headers: BTreeMap::new(),
            fallback_record: None,
            cache_hints: None,
        };

        // For `openai`, `anthropic`, and `google-ai-ultra`, verify RoutedLlmGateway selects PiBridge automatically
        if matches!(prov, "openai" | "anthropic" | "google-ai-ultra") {
            assert_eq!(routed.select_backend(&req), GatewayRoutingBackend::PiBridge);
        }

        let mut stream = if matches!(prov, "openai" | "anthropic" | "google-ai-ultra") {
            routed.stream_turn(req).await.unwrap()
        } else {
            bridge_gw.stream_turn(req).await.unwrap()
        };

        let mut got_text = String::new();
        let mut got_usage = None;
        while let Some(ev) = stream.next().await {
            match ev.unwrap() {
                InferenceStreamEvent::TextDelta { delta } => got_text.push_str(&delta),
                InferenceStreamEvent::Done { usage, .. } => got_usage = usage,
                _ => {}
            }
        }
        assert_eq!(
            got_text,
            expected_text,
            "mismatch for {prov}/{}",
            api.as_str()
        );
        let u = got_usage.expect("usage must be returned");
        assert_eq!(
            u.input_tokens,
            Some(exp_in),
            "input tokens mismatch for {prov}"
        );
        assert_eq!(
            u.output_tokens,
            Some(exp_out),
            "output tokens mismatch for {prov}"
        );
    }

    assert!(
        lease_acquires.load(Ordering::SeqCst) >= 5,
        "PiBridgeLeaseProvider must be invoked lazily for bridge calls"
    );

    let _ = child.kill().await;
    let _ = child.wait().await;

    // P2-4: After bridge stops (unreachable Unix socket), personal non-subscription API-key calls
    // MUST gracefully fall back to `PureRustGateway`, while subscription / cross-provider thinking
    // calls do NOT silently drop bridge semantics.
    let dead_bridge = Arc::new(PiBridgeGateway::new(
        tmp.path().join("missing-pi-bridge.sock"),
        false,
    ));
    let routed_dead =
        RoutedLlmGateway::for_space(false, Arc::new(PureRustGateway::new()), Some(dead_bridge));

    let fallback_req = InferenceRequest {
        invocation_id: "inv-bridge-fallback-openai".to_owned(),
        provider_id: "openai".to_owned(),
        api_format: InferenceApiFormat::OpenaiCompletions,
        base_url: format!("{mock_base}/openai/v1"),
        model_id: "gpt-4o".to_owned(),
        reasoning: None,
        max_tokens: Some(128),
        messages: vec![ChatMessage {
            role: "user".to_owned(),
            content: "Fallback test".to_owned(),
            thinking: None,
            thinking_signature: None,
            source_provider: None,
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }],
        tools: Vec::new(),
        auth: ProviderAuthMaterial {
            api_key: Some("sk-bridge-test".to_owned()),
            ..Default::default()
        },
        extra_headers: BTreeMap::new(),
        fallback_record: None,
        cache_hints: None,
    };
    assert_eq!(
        routed_dead.select_backend(&fallback_req),
        GatewayRoutingBackend::PiBridge
    );
    assert!(routed_dead.can_fallback_to_pure_rust(&fallback_req));
    let mut fb_stream = routed_dead.stream_turn(fallback_req).await.unwrap();
    let mut fb_text = String::new();
    while let Some(ev) = fb_stream.next().await {
        if let InferenceStreamEvent::TextDelta { delta } = ev.unwrap() {
            fb_text.push_str(&delta);
        }
    }
    assert_eq!(fb_text, "PiAI OpenAI Chat");

    // Cross-provider thinking request MUST NOT silently fall back when bridge is unavailable
    let cross_thinking_req = InferenceRequest {
        invocation_id: "inv-bridge-no-fallback-cross-thinking".to_owned(),
        provider_id: "openai".to_owned(),
        api_format: InferenceApiFormat::OpenaiCompletions,
        base_url: format!("{mock_base}/openai/v1"),
        model_id: "gpt-4o".to_owned(),
        reasoning: None,
        max_tokens: Some(128),
        messages: vec![ChatMessage {
            role: "assistant".to_owned(),
            content: "Prior reply".to_owned(),
            thinking: Some("Anthropic chain of thought".to_owned()),
            thinking_signature: Some("sig-1".to_owned()),
            source_provider: Some("anthropic".to_owned()),
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }],
        tools: Vec::new(),
        auth: ProviderAuthMaterial {
            api_key: Some("sk-bridge-test".to_owned()),
            ..Default::default()
        },
        extra_headers: BTreeMap::new(),
        fallback_record: None,
        cache_hints: None,
    };
    assert!(!routed_dead.can_fallback_to_pure_rust(&cross_thinking_req));
    assert!(routed_dead.stream_turn(cross_thinking_req).await.is_err());

    // Subscription OAuth request MUST NOT silently fall back when bridge is unavailable
    let oauth_req = InferenceRequest {
        invocation_id: "inv-bridge-no-fallback-oauth".to_owned(),
        provider_id: "openai-codex".to_owned(),
        api_format: InferenceApiFormat::OpenaiCodexResponses,
        base_url: format!("{mock_base}/openai-resp/v1"),
        model_id: "gpt-5".to_owned(),
        reasoning: None,
        max_tokens: Some(128),
        messages: vec![ChatMessage {
            role: "user".to_owned(),
            content: "Hi".to_owned(),
            thinking: None,
            thinking_signature: None,
            source_provider: None,
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }],
        tools: Vec::new(),
        auth: ProviderAuthMaterial {
            oauth_access_token: Some("oauth-tok-1".to_owned()),
            ..Default::default()
        },
        extra_headers: BTreeMap::new(),
        fallback_record: None,
        cache_hints: None,
    };
    assert!(!routed_dead.can_fallback_to_pure_rust(&oauth_req));
    assert!(routed_dead.stream_turn(oauth_req).await.is_err());
}
