//! Tests for model catalog discovery (pagination, OpenRouter endpoints, google-ai-ultra direct
//! plan catalog), REAL HTTP OAuth PKCE S256 + RFC 9449 DPoP exchange & refresh rotation,
//! 5-state auth sessions, and personal multi-account `AccountPool`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::inference::{InferenceApiFormat, ModelErrorCategory};
use botseat_messaging::{
    AccountHealthState, AccountPool, AccountSlot, AuthMethod, AuthSessionManager,
    AuthSessionStatus, OAuthProviderConfig, OAuthTokenBundle, ProviderAuthMaterial,
    ResolvedCredential, discover_provider_models, refresh_openrouter_model_endpoints,
    resolve_credential_ref,
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

async fn start_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn catalog_discovery_handles_pagination_openrouter_and_google_ultra_zero_network() {
    let google_hits = Arc::new(AtomicUsize::new(0));
    let gh = Arc::clone(&google_hits);

    let app = Router::new()
        .route(
            "/v1beta/models",
            get(move |State(c): State<Arc<AtomicUsize>>| async move {
                c.fetch_add(1, Ordering::SeqCst);
                Json(json!({"models": []}))
            }),
        )
        .route(
            "/v1/models",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("after").map(String::as_str) {
                    None => Json(json!({
                        "data": [
                            { "id": "deepseek-chat", "context_length": 65536 },
                            { "id": "text-embedding-3-large" }
                        ],
                        "has_more": true,
                        "last_id": "cursor-p2"
                    })),
                    Some("cursor-p2") => Json(json!({
                        "data": [
                            { "id": "deepseek-reasoner", "context_length": 131072 },
                            { "id": "whisper-1" }
                        ],
                        "has_more": true,
                        "last_id": "cursor-p2"
                    })),
                    _ => Json(json!({ "data": [] })),
                }
            }),
        )
        .route(
            "/openrouter/models/user",
            get(|| async {
                Json(json!({
                    "data": [
                        {
                            "id": "anthropic/claude-sonnet",
                            "context_length": 200000,
                            "architecture": { "output_modalities": ["text"], "input_modalities": ["text", "image"] },
                            "supported_parameters": ["tools", "temperature"]
                        },
                        {
                            "id": "no-tools/model",
                            "context_length": 100000,
                            "architecture": { "output_modalities": ["text"] },
                            "supported_parameters": ["temperature"]
                        }
                    ]
                }))
            }),
        )
        .route(
            "/openrouter/models/anthropic/claude-sonnet/endpoints",
            get(|| async {
                Json(json!({
                    "data": {
                        "endpoints": [
                            { "max_prompt_tokens": 128000, "pricing": { "prompt": "0.000003", "completion": "0.000015" } },
                            { "max_prompt_tokens": 64000, "pricing": { "prompt": "0.000002", "completion": "0.000010" } }
                        ]
                    }
                }))
            }),
        )
        .with_state(gh);

    let base = start_mock(app).await;
    let client = reqwest::Client::new();

    // 1. google-ai-ultra reads plan catalog directly with ZERO `/v1beta/models` calls
    let ultra = discover_provider_models(
        &client,
        "google-ai-ultra",
        InferenceApiFormat::GoogleInteractions,
        &base,
        &ProviderAuthMaterial::default(),
    )
    .await
    .unwrap();
    assert_eq!(google_hits.load(Ordering::SeqCst), 0);
    assert_eq!(ultra[0].id, "gemini-4-hydrogen");
    assert_eq!(ultra[0].powered_by.as_deref(), Some("pi"));

    // 2. Paginated discovery filters non-chat models and guards cursor loops
    let ds_models = discover_provider_models(
        &client,
        "deepseek-api",
        InferenceApiFormat::OpenaiCompletions,
        &format!("{base}/v1"),
        &ProviderAuthMaterial {
            api_key: Some("sk-ds".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let ids: Vec<&str> = ds_models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["deepseek-chat", "deepseek-reasoner"]);

    // 3. OpenRouter filters output_modalities & tools, then refreshes min max_prompt_tokens & pricing
    let mut or_models = discover_provider_models(
        &client,
        "openrouter",
        InferenceApiFormat::OpenaiCompletions,
        &format!("{base}/openrouter"),
        &ProviderAuthMaterial {
            api_key: Some("sk-or".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(or_models.len(), 1);
    assert_eq!(or_models[0].id, "anthropic/claude-sonnet");
    refresh_openrouter_model_endpoints(
        &client,
        &format!("{base}/openrouter"),
        "sk-or",
        &mut or_models[0],
    )
    .await
    .unwrap();
    assert_eq!(or_models[0].context_window, Some(64_000));
    assert_eq!(or_models[0].cost_per_million_input, Some(2.0));
    assert_eq!(or_models[0].cost_per_million_output, Some(10.0));
}

#[tokio::test]
async fn real_oauth_pkce_dpop_code_exchange_refresh_rotation_and_lifecycle() {
    let dpop_token_hits = Arc::new(AtomicUsize::new(0));
    let expected_challenge: Arc<std::sync::Mutex<String>> =
        Arc::new(std::sync::Mutex::new(String::new()));

    let hits_clone = Arc::clone(&dpop_token_hits);
    let chal_clone = Arc::clone(&expected_challenge);

    let mock_oauth = Router::new().route(
        "/oauth/token",
        post(
            move |headers: HeaderMap, Form(form): Form<HashMap<String, String>>| {
                let hits = Arc::clone(&hits_clone);
                let chal = Arc::clone(&chal_clone);
                async move {
                    // Verify real RFC 9449 DPoP proof header!
                    let dpop_jwt = headers
                        .get("dpop")
                        .and_then(|v| v.to_str().ok())
                        .expect("google-ai-ultra token endpoint MUST receive DPoP proof header");
                    let parts: Vec<&str> = dpop_jwt.split('.').collect();
                    assert_eq!(parts.len(), 3);
                    let hdr_json: Value = serde_json::from_slice(
                        &URL_SAFE_NO_PAD.decode(parts[0]).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(hdr_json["typ"], "dpop+jwt");
                    assert_eq!(hdr_json["alg"], "ES256");
                    assert_eq!(hdr_json["jwk"]["crv"], "P-256");
                    let pay_json: Value = serde_json::from_slice(
                        &URL_SAFE_NO_PAD.decode(parts[1]).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(pay_json["htm"], "POST");

                    let attempt = hits.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        // First hit challenges with `use_dpop_nonce`
                        return (
                            StatusCode::BAD_REQUEST,
                            [("dpop-nonce", "oauth-nonce-777")],
                            Json(json!({ "error": "use_dpop_nonce" })),
                        )
                            .into_response();
                    }

                    assert_eq!(form.get("client_id").map(String::as_str), Some("test-google-cid"));
                    let grant_type = form.get("grant_type").map(String::as_str).unwrap_or("");
                    if grant_type == "authorization_code" {
                        assert_eq!(pay_json["nonce"], "oauth-nonce-777");
                        assert_eq!(form.get("code").map(String::as_str), Some("real-auth-code-99"));
                        // Cryptographically verify PKCE S256: BASE64URL(SHA256(code_verifier)) == code_challenge!
                        let verifier = form.get("code_verifier").expect("code_verifier required");
                        let computed_challenge =
                            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        assert_eq!(computed_challenge, *chal.lock().unwrap());

                        return (
                            StatusCode::OK,
                            [("dpop-nonce", "oauth-nonce-888")],
                            Json(json!({
                                "access_token": "ya29.real-exchanged-access-1",
                                "refresh_token": "1//real-refresh-1",
                                "expires_in": 3600,
                                "token_type": "DPoP",
                                "scope": "openid https://www.googleapis.com/auth/generative-language.peruserquota"
                            })),
                        )
                            .into_response();
                    }

                    if grant_type == "refresh_token" {
                        assert_eq!(form.get("refresh_token").map(String::as_str), Some("1//real-refresh-1"));
                        assert_eq!(pay_json["nonce"], "oauth-nonce-888");
                        return (
                            StatusCode::OK,
                            [("dpop-nonce", "oauth-nonce-999")],
                            Json(json!({
                                "access_token": "ya29.real-refreshed-access-2",
                                "refresh_token": "1//real-refresh-rotated-2",
                                "expires_in": 7200,
                                "token_type": "DPoP",
                                "scope": "openid https://www.googleapis.com/auth/generative-language.peruserquota"
                            })),
                        )
                            .into_response();
                    }

                    (StatusCode::BAD_REQUEST, Json(json!({ "error": "unsupported_grant_type" })))
                        .into_response()
                }
            },
        ),
    );
    let base = start_mock(mock_oauth).await;

    let mgr = AuthSessionManager::new();
    mgr.set_oauth_provider_override(OAuthProviderConfig {
        provider_id: "google-ai-ultra".to_owned(),
        client_id: "test-google-cid".to_owned(),
        authorize_url: format!("{base}/oauth/authorize"),
        token_url: format!("{base}/oauth/token"),
        default_redirect_uri: "http://127.0.0.1:8085/oauth2callback".to_owned(),
        scopes: "openid https://www.googleapis.com/auth/generative-language.peruserquota"
            .to_owned(),
        use_dpop: true,
        token_body_json: false,
        required_scope: Some("peruserquota".to_owned()),
        powered_by: Some("pi".to_owned()),
    })
    .await;

    let t0 = Utc::now();
    let s1 = mgr
        .start_session_at("google-ai-ultra", AuthMethod::Oauth, None, t0)
        .await
        .unwrap();
    assert_eq!(s1.status, AuthSessionStatus::Waiting);
    assert_eq!(s1.powered_by.as_deref(), Some("pi"));
    let auth_url = url::Url::parse(s1.authorization_url.as_deref().unwrap()).unwrap();
    let qp: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
    assert_eq!(
        qp.get("client_id").map(String::as_str),
        Some("test-google-cid")
    );
    assert_eq!(
        qp.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    *expected_challenge.lock().unwrap() = qp.get("code_challenge").unwrap().clone();
    let state = qp.get("state").unwrap().clone();

    // Concurrent session for same provider MUST fail
    assert!(
        mgr.start_session_at("google-ai-ultra", AuthMethod::Oauth, None, t0)
            .await
            .is_err()
    );

    // Unsafe notice URL (http or credentialed) is stripped
    mgr.add_notice(
        &s1.session_id,
        "unsafe http",
        Some("http://evil.example/terms".to_owned()),
    )
    .await;
    mgr.add_notice(
        &s1.session_id,
        "unsafe cred",
        Some("https://user:pass@evil.example/terms".to_owned()),
    )
    .await;
    let view = mgr.get_session_at(&s1.session_id, t0).await.unwrap();
    assert!(view.notices.iter().all(|n| {
        n.url
            .as_deref()
            .is_none_or(|u| u.starts_with("https://") && !u.contains('@'))
    }));

    // Submit real callback URL -> hits Mock OAuth token_url with PKCE code_verifier & DPoP proof!
    let callback_url =
        format!("http://127.0.0.1:8085/oauth2callback?code=real-auth-code-99&state={state}");
    let outcome = mgr
        .respond_at(
            &s1.session_id,
            &callback_url,
            None,
            t0 + Duration::seconds(5),
        )
        .await
        .unwrap();
    assert_eq!(outcome.view.status, AuthSessionStatus::Connected);
    assert_eq!(dpop_token_hits.load(Ordering::SeqCst), 2); // 1st use_dpop_nonce + 2nd success!

    let bundle: OAuthTokenBundle = serde_json::from_value(outcome.credentials.unwrap()).unwrap();
    assert_eq!(bundle.access, "ya29.real-exchanged-access-1");
    assert_eq!(bundle.refresh, "1//real-refresh-1");
    assert_eq!(bundle.dpop_nonce.as_deref(), Some("oauth-nonce-888"));
    assert!(bundle.dpop_key.is_some());

    // Real HTTP refresh token rotation!
    let refreshed = mgr
        .refresh_provider_oauth("google-ai-ultra", &bundle)
        .await
        .unwrap();
    assert_eq!(refreshed.access, "ya29.real-refreshed-access-2");
    assert_eq!(refreshed.refresh, "1//real-refresh-rotated-2");
    assert_eq!(refreshed.dpop_nonce.as_deref(), Some("oauth-nonce-999"));

    // Unfinished session auto-cancels after 15m and cleans up after 30m
    let s2 = mgr
        .start_session_at("openai", AuthMethod::ApiKey, None, t0)
        .await
        .unwrap();
    let timed_out = mgr
        .get_session_at(&s2.session_id, t0 + Duration::minutes(16))
        .await
        .unwrap();
    assert_eq!(timed_out.status, AuthSessionStatus::Cancelled);
    assert!(
        mgr.get_session_at(&s2.session_id, t0 + Duration::minutes(50))
            .await
            .is_none()
    );
}

#[test]
fn account_pool_failover_cooldown_recovery_and_five_credential_refs() {
    let now = Utc::now();
    let mut pool = AccountPool::new(vec![
        AccountSlot {
            profile_id: "acct-b".to_owned(),
            provider_id: "openai".to_owned(),
            priority: 1,
            enabled: true,
            credential_ref: "api_key:sk-slot-b".to_owned(),
            capabilities: vec!["chat".to_owned()],
            supports_image_input: true,
            health_state: AccountHealthState::Healthy,
            cooldown_until: None,
            last_error: None,
        },
        AccountSlot {
            profile_id: "acct-a".to_owned(),
            provider_id: "openai".to_owned(),
            priority: 0,
            enabled: true,
            credential_ref: "inline:sk-slot-a".to_owned(),
            capabilities: vec!["chat".to_owned()],
            supports_image_input: false,
            health_state: AccountHealthState::Healthy,
            cooldown_until: None,
            last_error: None,
        },
        AccountSlot {
            profile_id: "acct-c".to_owned(),
            provider_id: "openai".to_owned(),
            priority: 2,
            enabled: true,
            credential_ref: "oauth:tok-slot-c".to_owned(),
            capabilities: vec!["chat".to_owned()],
            supports_image_input: true,
            health_state: AccountHealthState::Healthy,
            cooldown_until: None,
            last_error: None,
        },
    ]);

    let excluded = HashSet::new();
    let img_slot = pool
        .select_slot("openai", Some("chat"), true, &excluded, now)
        .unwrap();
    assert_eq!(img_slot.profile_id, "acct-b");

    let first = pool
        .select_slot("openai", Some("chat"), false, &excluded, now)
        .unwrap();
    assert_eq!(first.profile_id, "acct-a");

    pool.record_failure(
        "openai",
        "acct-a",
        ModelErrorCategory::RateLimited,
        Some(30),
        "429",
        now,
    );
    let second = pool
        .select_slot(
            "openai",
            Some("chat"),
            false,
            &excluded,
            now + Duration::seconds(5),
        )
        .unwrap();
    assert_eq!(second.profile_id, "acct-b");

    pool.record_failure(
        "openai",
        "acct-b",
        ModelErrorCategory::AccountQuotaExhausted,
        None,
        "402",
        now,
    );
    let third = pool
        .select_slot(
            "openai",
            Some("chat"),
            false,
            &excluded,
            now + Duration::seconds(10),
        )
        .unwrap();
    assert_eq!(third.profile_id, "acct-c");

    pool.record_failure(
        "openai",
        "acct-c",
        ModelErrorCategory::AuthInvalid,
        None,
        "401",
        now,
    );
    assert!(
        pool.select_slot(
            "openai",
            Some("chat"),
            false,
            &excluded,
            now + Duration::seconds(15)
        )
        .is_none()
    );

    let recovered = pool
        .select_slot(
            "openai",
            Some("chat"),
            false,
            &excluded,
            now + Duration::seconds(35),
        )
        .unwrap();
    assert_eq!(recovered.profile_id, "acct-a");

    let mut excl_a = HashSet::new();
    excl_a.insert("acct-a".to_owned());
    let recovered_b = pool
        .select_slot(
            "openai",
            Some("chat"),
            false,
            &excl_a,
            now + Duration::minutes(31),
        )
        .unwrap();
    assert_eq!(recovered_b.profile_id, "acct-b");

    let tmp = tempfile::tempdir().unwrap();
    let key_file = tmp.path().join("key.txt");
    std::fs::write(&key_file, "sk-from-file\n").unwrap();
    let mut auth_store = HashMap::new();
    auth_store.insert("k1".to_owned(), "sk-from-auth".to_owned());

    assert_eq!(
        resolve_credential_ref("default", Some("sk-default"), &auth_store).unwrap(),
        ResolvedCredential::ApiKey("sk-default".to_owned())
    );
    assert_eq!(
        resolve_credential_ref("auth:k1", None, &auth_store).unwrap(),
        ResolvedCredential::ApiKey("sk-from-auth".to_owned())
    );
    assert_eq!(
        resolve_credential_ref(&format!("file:{}", key_file.display()), None, &auth_store).unwrap(),
        ResolvedCredential::ApiKey("sk-from-file".to_owned())
    );
    assert_eq!(
        resolve_credential_ref("inline:sk-inline", None, &auth_store).unwrap(),
        ResolvedCredential::ApiKey("sk-inline".to_owned())
    );
    assert_eq!(
        resolve_credential_ref("oauth:tok-123", None, &auth_store).unwrap(),
        ResolvedCredential::OAuthToken("tok-123".to_owned())
    );
    assert!(resolve_credential_ref("env:PATH", None, &auth_store).is_ok());
}

#[tokio::test]
async fn cancelling_during_token_exchange_discards_the_response() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let notify = started.clone();
    let wait = release.clone();
    let base = start_mock(Router::new().route(
        "/token",
        post(move || async move {
            notify.notify_one();
            wait.notified().await;
            Json(json!({"access_token":"fixture","refresh_token":"fixture","expires_in":3600}))
        }),
    ))
    .await;
    let manager = AuthSessionManager::new();
    let mut config = botseat_messaging::default_oauth_provider_config("openai-codex").unwrap();
    config.token_url = format!("{base}/token");
    manager.set_oauth_provider_override(config).await;
    let session = manager
        .start_session("openai-codex", AuthMethod::Oauth, None)
        .await
        .unwrap();
    let exchange = manager.clone();
    let id = session.session_id.clone();
    let response =
        tokio::spawn(async move { exchange.respond(&id, "fixture", None).await.unwrap() });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    manager.cancel(&session.session_id).await.unwrap();
    release.notify_one();
    let outcome = response.await.unwrap();
    assert_eq!(outcome.view.status, AuthSessionStatus::Cancelled);
    assert!(outcome.credentials.is_none());
}

#[tokio::test]
async fn cancellation_waits_for_an_in_progress_credential_commit() {
    let manager = AuthSessionManager::new();
    let session = manager
        .start_session("openai", AuthMethod::ApiKey, None)
        .await
        .unwrap();
    let sid = &session.session_id;
    manager
        .prepare_response_at(sid, "fixture", Utc::now())
        .await
        .unwrap();
    let guard = manager.lock_completion(sid).await.unwrap();
    let cancel = manager.cancel(sid);
    tokio::pin!(cancel);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut cancel)
            .await
            .is_err()
    );
    manager.finish_response(sid, true).await.unwrap();
    drop(guard);
    assert_eq!(cancel.await.unwrap().status, AuthSessionStatus::Connected);
}

#[tokio::test]
async fn opencode_inference_discovery_and_stream_send_official_headers_and_paths() {
    use botseat_core::inference::{BOTSEAT_CLIENT_USER_AGENT, OPENCODE_SESSION_HEADER};
    use botseat_messaging::{
        ChatMessage, InferenceRequest, InferenceStreamEvent, ModelStreamGateway, PureRustGateway,
    };
    use futures_util::StreamExt;
    use std::collections::BTreeMap;

    let app = Router::new()
        .route(
            "/inference/v1/models",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("user-agent").and_then(|v| v.to_str().ok()),
                    Some(BOTSEAT_CLIENT_USER_AGENT)
                );
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer oc_sk_test")
                );
                Json(json!({ "data": [{ "id": "glm-5.3" }] }))
            }),
        )
        .route(
            "/inference/go/v1/models",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("user-agent").and_then(|v| v.to_str().ok()),
                    Some(BOTSEAT_CLIENT_USER_AGENT)
                );
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer oc_sk_go")
                );
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some("oc_sk_go")
                );
                Json(json!({ "data": [{ "id": "kimi-k3" }] }))
            }),
        )
        .route(
            "/inference/go/anthropic/v1/messages",
            post(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("user-agent").and_then(|v| v.to_str().ok()),
                    Some(BOTSEAT_CLIENT_USER_AGENT)
                );
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer oc_sk_go")
                );
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some("oc_sk_go")
                );
                assert_eq!(
                    headers
                        .get(OPENCODE_SESSION_HEADER)
                        .and_then(|v| v.to_str().ok()),
                    Some("botseat-bot-stable-1")
                );
                let sse = concat!(
                    "event: message_start\n",
                    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n",
                    "event: content_block_delta\n",
                    "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"OK\"}}\n\n",
                    "event: message_delta\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
                    "event: message_stop\n",
                    "data: {\"type\":\"message_stop\"}\n\n"
                );
                ([("content-type", "text/event-stream")], sse)
            }),
        );

    let base = start_mock(app).await;
    let client = reqwest::Client::new();

    // 1. OpenCode Console Inference OpenAI base URL resolves catalog to `/inference/v1/models`
    let zen_models = discover_provider_models(
        &client,
        "opencode",
        InferenceApiFormat::OpenaiCompletions,
        &format!("{base}/inference/openai/v1"),
        &ProviderAuthMaterial {
            api_key: Some("oc_sk_test".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(zen_models.len(), 1);
    assert_eq!(zen_models[0].id, "glm-5.3");

    // 2. OpenCode Go Anthropic base URL resolves catalog to `/inference/go/v1/models` with Bearer + x-api-key
    let go_models = discover_provider_models(
        &client,
        "opencode-go-api-anthropic",
        InferenceApiFormat::AnthropicMessages,
        &format!("{base}/inference/go/anthropic"),
        &ProviderAuthMaterial {
            api_key: Some("oc_sk_go".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(go_models.len(), 1);
    assert_eq!(go_models[0].id, "kimi-k3");

    // 3. PureRustGateway sends BotSeat User-Agent, stable x-opencode-session, and Bearer auth on Anthropic Messages
    let gw = PureRustGateway::new();
    let mut extra_headers = BTreeMap::new();
    extra_headers.insert(
        OPENCODE_SESSION_HEADER.to_owned(),
        "botseat-bot-stable-1".to_owned(),
    );
    let mut stream = gw
        .stream_turn(InferenceRequest {
            invocation_id: "inv-opencode-1".to_owned(),
            provider_id: "opencode-go-api-anthropic".to_owned(),
            api_format: InferenceApiFormat::AnthropicMessages,
            base_url: format!("{base}/inference/go/anthropic"),
            model_id: "kimi-k3".to_owned(),
            reasoning: None,
            max_tokens: Some(32),
            messages: vec![ChatMessage {
                role: "user".to_owned(),
                content: "Reply OK".to_owned(),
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
                api_key: Some("oc_sk_go".to_owned()),
                ..Default::default()
            },
            extra_headers,
            fallback_record: None,
            cache_hints: None,
        })
        .await
        .unwrap();

    let mut text = String::new();
    while let Some(ev) = stream.next().await {
        if let Ok(InferenceStreamEvent::TextDelta { delta }) = ev {
            text.push_str(&delta);
        }
    }
    assert_eq!(text, "OK");
}
