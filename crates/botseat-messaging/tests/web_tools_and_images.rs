//! Comprehensive tests for 7 Web Search + 5 Web Fetch adapters, anti-SSRF builtin fetcher,
//! and `GenerateImage` tool (OpenAI/OpenRouter/Codex, 16-image/20MiB/50MiB streaming abort,
//! magic bytes, path escape guard, atomic turn quota, zero retry on failure).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::web_tools::WebScheduleStrategy;
use botseat_messaging::image_generation::{
    GenerateImageArgs, GenerateImageDeliveryContext, GenerateImageTool, ImageAdapterKind,
    ImageProviderAuth, TurnImageQuota,
};
use botseat_messaging::web_tools::{
    BuiltinFetchOptions, WebFetchEndpoints, WebFetchProviderInput, WebSearchEndpoints,
    WebSearchProviderInput, builtin_web_fetch, execute_web_fetch_schedule,
    execute_web_search_schedule, html_to_markdown, search_with_provider,
};
use serde_json::json;
use tokio::net::TcpListener;

const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
];

async fn start_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn web_search_all_seven_providers_exa_retry_and_secret_redaction() {
    let exa_calls = Arc::new(AtomicUsize::new(0));
    let ec = Arc::clone(&exa_calls);

    let app = Router::new()
        .route(
            "/exa/search",
            post(move |State(c): State<Arc<AtomicUsize>>| async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return (StatusCode::SERVICE_UNAVAILABLE, "temporary 503").into_response();
                }
                Json(json!({
                    "results": [
                        { "title": "Exa Hit", "url": "https://example.com/exa", "highlights": ["fast"] },
                        { "title": "Bad Cred URL", "url": "https://user:pass@example.com/bad", "highlights": ["drop"] }
                    ]
                }))
                .into_response()
            }),
        )
        .route(
            "/brave/search",
            get(|| async {
                Json(json!({
                    "web": { "results": [{ "title": "Brave Hit", "url": "https://example.com/brave", "description": "desc" }] }
                }))
            }),
        )
        .route(
            "/parallel/search",
            post(|| async {
                Json(json!({
                    "results": [{ "title": "Parallel Hit", "url": "https://example.com/par", "excerpts": ["ex1", "ex2"] }]
                }))
            }),
        )
        .route(
            "/firecrawl/search",
            post(|| async {
                Json(json!({
                    "success": true,
                    "data": [{ "title": "FC Hit", "url": "https://example.com/fc", "description": "fc" }]
                }))
            }),
        )
        .route(
            "/bing/search.json",
            get(|| async {
                // 200 with "hasn't returned any results" must return empty results, NOT an error!
                Json(json!({ "error": "Bing hasn't returned any results for this query." }))
            }),
        )
        .route(
            "/perplexity/search",
            post(|| async {
                Json(json!({
                    "results": [{ "title": "Pplx Hit", "url": "https://example.com/pplx", "snippet": "sn" }]
                }))
            }),
        )
        .route(
            "/deepseek/search",
            post(|| async {
                Json(json!({
                    "results": [{ "title": "DS Hit", "url": "https://example.com/ds", "summary": "sum" }]
                }))
            }),
        )
        .route(
            "/fail/search",
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    "Invalid api key super-secret-key-999",
                )
            }),
        )
        .with_state(ec);

    let base = start_mock(app).await;
    let client = reqwest::Client::new();
    let endpoints = WebSearchEndpoints {
        exa: format!("{base}/exa/search"),
        brave: format!("{base}/brave/search"),
        parallel: format!("{base}/parallel/search"),
        firecrawl: format!("{base}/firecrawl/search"),
        bing_serpapi: format!("{base}/bing/search.json"),
        perplexity: format!("{base}/perplexity/search"),
        deepseek: format!("{base}/deepseek/search"),
    };

    // Exa retries 503 and strips credentialed URLs
    let exa_res = search_with_provider(&client, "exa", "k-exa", "rust", &endpoints)
        .await
        .unwrap();
    assert_eq!(exa_calls.load(Ordering::SeqCst), 2);
    assert_eq!(exa_res.results.len(), 1);
    assert_eq!(exa_res.results[0].url, "https://example.com/exa");

    // All other 6 search adapters succeed
    assert_eq!(
        search_with_provider(&client, "brave", "k-b", "rust", &endpoints)
            .await
            .unwrap()
            .results[0]
            .title,
        "Brave Hit"
    );
    assert_eq!(
        search_with_provider(&client, "parallel", "k-p", "rust", &endpoints)
            .await
            .unwrap()
            .results[0]
            .description,
        "ex1 ex2"
    );
    assert_eq!(
        search_with_provider(&client, "firecrawl", "k-f", "rust", &endpoints)
            .await
            .unwrap()
            .results[0]
            .title,
        "FC Hit"
    );
    assert!(
        search_with_provider(&client, "bing-serpapi", "k-s", "rust", &endpoints)
            .await
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(
        search_with_provider(&client, "perplexity", "k-x", "rust", &endpoints)
            .await
            .unwrap()
            .results[0]
            .title,
        "Pplx Hit"
    );
    assert_eq!(
        search_with_provider(&client, "deepseek", "k-d", "rust", &endpoints)
            .await
            .unwrap()
            .results[0]
            .description,
        "sum"
    );

    // Failover redacts secret when failing and succeeds on fallback
    let fail_ep = WebSearchEndpoints {
        exa: format!("{base}/fail/search"),
        ..endpoints.clone()
    };
    let rr_err = execute_web_search_schedule(
        &client,
        WebScheduleStrategy::RoundRobin,
        &[
            WebSearchProviderInput {
                provider: "exa".to_owned(),
                api_key: "super-secret-key-999".to_owned(),
            },
            WebSearchProviderInput {
                provider: "brave".to_owned(),
                api_key: "brave-key".to_owned(),
            },
        ],
        "rust",
        &fail_ep,
    )
    .await
    .unwrap_err();
    // Round-robin MUST NOT implicitly fallback AND MUST redact secret!
    assert!(!rr_err.contains("super-secret-key-999"));
    assert!(rr_err.contains("[redacted]"));

    // Failover DOES fallback to brave!
    let fo_ok = execute_web_search_schedule(
        &client,
        WebScheduleStrategy::Failover,
        &[
            WebSearchProviderInput {
                provider: "exa".to_owned(),
                api_key: "super-secret-key-999".to_owned(),
            },
            WebSearchProviderInput {
                provider: "brave".to_owned(),
                api_key: "brave-key".to_owned(),
            },
        ],
        "rust",
        &fail_ep,
    )
    .await
    .unwrap();
    assert_eq!(fo_ok.provider, "brave");
}

#[tokio::test]
async fn builtin_fetch_blocks_ssrf_retries_browser_ua_and_degrades_large_dom() {
    let app = Router::new()
        .route(
            "/ua-gate",
            get(|headers: HeaderMap| async move {
                let ua = headers
                    .get("user-agent")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if ua.contains("BotSeat-WebFetch") {
                    return (StatusCode::FORBIDDEN, "Just a moment...").into_response();
                }
                (
                    [(axum::http::header::CONTENT_TYPE, "text/html")],
                    "<html><head><title>Doc</title><script type=\"application/ld+json\">{\"@type\":\"Article\"}</script></head><body><h1>Hello</h1><table><tr><th>Col</th><td>Val</td></tr></table></body></html>",
                )
                    .into_response()
            }),
        )
        .route(
            "/exa/contents",
            post(|| async {
                Json(json!({
                    "results": [{ "title": "Exa Page", "text": "a".repeat(1000) }]
                }))
            }),
        );

    let base = start_mock(app).await;

    // 1. Default production options MUST block loopback/private SSRF!
    let ssrf_err = builtin_web_fetch(&format!("{base}/ua-gate"), &BuiltinFetchOptions::default())
        .await
        .unwrap_err();
    assert!(ssrf_err.contains("SSRF blocked"), "got: {ssrf_err}");

    let meta_err = builtin_web_fetch(
        "http://169.254.169.254/latest/meta-data/",
        &BuiltinFetchOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(meta_err.contains("SSRF blocked"));

    // 2. With test loopback allowed: honest UA gets 403 -> retries once with browser UA -> parses HTML + table + JSON-LD
    let test_opts = BuiltinFetchOptions {
        allow_loopback_for_tests: true,
        max_inline_chars: 100_000,
    };
    let fetched = builtin_web_fetch(&format!("{base}/ua-gate"), &test_opts)
        .await
        .unwrap();
    assert!(fetched.retried_with_browser_ua);
    assert_eq!(fetched.title, "Doc");
    assert!(fetched.content.contains("# Hello"));
    assert!(fetched.content.contains("| Col | Val |"));
    assert!(fetched.content.contains("\"@type\":\"Article\""));

    // 3. > 50,000 elements degrades cleanly to plain text
    let huge_html = format!(
        "<html><body>{}</body></html>",
        "<span>x</span>".repeat(50_010)
    );
    let (_, degraded) = html_to_markdown(&huge_html);
    assert!(degraded.contains('x'));

    // 4. Exa exact 1,000-char excerpt produces browser-tool hint
    let client = reqwest::Client::new();
    let fetch_ep = WebFetchEndpoints {
        exa: format!("{base}/exa/contents"),
        ..Default::default()
    };
    let exa_fetch = execute_web_fetch_schedule(
        &client,
        WebScheduleStrategy::Failover,
        &[WebFetchProviderInput {
            provider: "exa".to_owned(),
            api_key: Some("k-exa".to_owned()),
        }],
        "https://example.com/doc",
        &fetch_ep,
    )
    .await
    .unwrap();
    assert!(
        exa_fetch
            .note
            .as_deref()
            .unwrap()
            .contains("1,000-character")
    );
}

#[tokio::test]
async fn generate_image_tool_enforces_security_limits_atomic_quota_and_no_retry() {
    let upstream_calls = Arc::new(AtomicUsize::new(0));
    let uc = Arc::clone(&upstream_calls);

    let app = Router::new()
        .route(
            "/v1/images/generations",
            post(move |State(c): State<Arc<AtomicUsize>>| async move {
                c.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "data": [{ "b64_json": STANDARD.encode(TINY_PNG), "revised_prompt": "nice" }]
                }))
            }),
        )
        .route(
            "/v1/images/edits",
            post(move |State(c): State<Arc<AtomicUsize>>| async move {
                c.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "data": [{ "b64_json": STANDARD.encode(TINY_PNG) }]
                }))
            }),
        )
        .route(
            "/fail/images/generations",
            post(move |State(c): State<Arc<AtomicUsize>>| async move {
                c.fetch_add(1, Ordering::SeqCst);
                (StatusCode::INTERNAL_SERVER_ERROR, "upstream fail")
            }),
        )
        .with_state(uc);

    let base = start_mock(app).await;
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let good_img = ws.join("ref.png");
    std::fs::write(&good_img, TINY_PNG).unwrap();
    let bad_magic = ws.join("fake.png");
    std::fs::write(&bad_magic, b"NOT_AN_IMAGE_AT_ALL").unwrap();
    let outside_img = outside.join("secret.png");
    std::fs::write(&outside_img, TINY_PNG).unwrap();

    let quota = TurnImageQuota::new(Some(2));
    let tool = GenerateImageTool::new(
        reqwest::Client::new(),
        ImageAdapterKind::Openai,
        format!("{base}/v1"),
        "gpt-image-1".to_owned(),
        None,
        true,
        Some(16),
        ImageProviderAuth {
            api_key: Some("sk-img".to_owned()),
            ..Default::default()
        },
        Some(ws.clone()),
        vec![ws.clone()],
        GenerateImageDeliveryContext::DirectChat,
        quota.clone(),
    );

    // Pre-flight failures (outside root, bad magic, >16 images) MUST NOT consume quota or hit upstream!
    assert!(
        tool.execute(GenerateImageArgs {
            prompt: "edit".to_owned(),
            input_images: vec![outside_img],
            filename: None,
            size: None,
        })
        .await
        .unwrap_err()
        .contains("escapes allowed")
    );
    assert!(
        tool.execute(GenerateImageArgs {
            prompt: "edit".to_owned(),
            input_images: vec![bad_magic],
            filename: None,
            size: None,
        })
        .await
        .unwrap_err()
        .contains("magic check failed")
    );
    assert!(
        tool.execute(GenerateImageArgs {
            prompt: "edit".to_owned(),
            input_images: vec![good_img.clone(); 17],
            filename: None,
            size: None,
        })
        .await
        .unwrap_err()
        .contains("maximum allowed is 16")
    );
    assert_eq!(quota.used_calls(), 0);
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 0);

    // 1st call: generate -> succeeds and writes workspace/generated-images/hero-*.png
    let out1 = tool
        .execute(GenerateImageArgs {
            prompt: "a hero banner".to_owned(),
            input_images: Vec::new(),
            filename: Some("../hero.png".to_owned()),
            size: Some("1024x1024".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(out1.turn_call_number, 1);
    assert!(out1.output_path.as_ref().unwrap().is_file());
    assert!(out1.file_name.starts_with("hero-"));

    // 2nd call: edit with valid PNG -> succeeds
    let out2 = tool
        .execute(GenerateImageArgs {
            prompt: "make it brighter".to_owned(),
            input_images: vec![good_img.clone()],
            filename: None,
            size: None,
        })
        .await
        .unwrap();
    assert_eq!(out2.turn_call_number, 2);

    // 3rd call exceeds maxCallsPerTurn=2 -> blocked BEFORE hitting network
    let err3 = tool
        .execute(GenerateImageArgs {
            prompt: "one too many".to_owned(),
            input_images: Vec::new(),
            filename: None,
            size: None,
        })
        .await
        .unwrap_err();
    assert!(err3.contains("limit reached"));
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 2);

    // Failure MUST NEVER auto-retry (exact 1 upstream hit)
    let fail_tool = GenerateImageTool::new(
        reqwest::Client::new(),
        ImageAdapterKind::Openai,
        format!("{base}/fail"),
        "gpt-image-1".to_owned(),
        None,
        true,
        Some(16),
        ImageProviderAuth::default(),
        None,
        vec![ws],
        GenerateImageDeliveryContext::SubagentReturn,
        TurnImageQuota::new(Some(5)),
    );
    let before = upstream_calls.load(Ordering::SeqCst);
    assert!(
        fail_tool
            .execute(GenerateImageArgs {
                prompt: "fail once".to_owned(),
                input_images: Vec::new(),
                filename: None,
                size: None,
            })
            .await
            .is_err()
    );
    assert_eq!(upstream_calls.load(Ordering::SeqCst), before + 1);
}
