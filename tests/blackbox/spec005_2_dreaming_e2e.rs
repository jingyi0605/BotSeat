//! Real-daemon blackbox E2E for Spec 005.2 (dreaming):
//! a REAL `botseat-daemon --role=all` against an ephemeral PostgreSQL 17 database and a local
//! OpenAI-compatible mock model. The owner chats with a bot, triggers "dream now", and the
//! dream reads the transcript, calls `memory_write` / `memory_retire`, and lands in the journal.
//! Covers auto-apply, review mode (partial apply, discard, 409 on re-review) and undoing a dream.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_db::{PgPoolFactory, run_migrations, validate_test_database_url};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::process::Child;
use url::Url;
use uuid::Uuid;

const DREAM_MARKER: &str = "You are dreaming";
const GREETING_HINT_MARKER: &str = "this direct chat with your owner is still empty";
const CHAT_REPLY: &str = "好的，我记下了。";
const DREAM_JOURNAL: &str = "梦里回顾了和主人的对话，记住了主人的新信息。";

async fn isolated_db() -> String {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_dream_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    assert_eq!(run_migrations(&pool).await.unwrap().table_count, 84);
    pool.close().await;
    u.to_string()
}

async fn start_mock_http(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn sse(frames: Vec<Value>, finish: &str) -> axum::response::Response {
    let mut out = String::new();
    for f in frames {
        out.push_str(&format!("data: {f}\n\n"));
    }
    let fin = json!({"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    let usage = json!({"id":"c","object":"chat.completion.chunk","choices":[],"usage":{"prompt_tokens":50,"completion_tokens":10,"total_tokens":60}});
    out.push_str(&format!("data: {fin}\n\ndata: {usage}\n\ndata: [DONE]\n\n"));
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(out),
    )
        .into_response()
}

fn sse_text(text: &str) -> axum::response::Response {
    sse(
        vec![
            json!({"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":text},"finish_reason":null}]}),
        ],
        "stop",
    )
}

fn sse_tools(calls: &[(&str, &str, Value)]) -> axum::response::Response {
    let frames = calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":idx,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":null}]})
        })
        .collect();
    sse(frames, "tool_calls")
}

fn text_of(body: &Value, role: &str) -> String {
    body["messages"]
        .as_array()
        .map(|msgs| {
            msgs.iter()
                .filter(|m| m["role"] == role)
                .filter_map(|m| m["content"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// First `"logicalId":"..."` in the dream prompt's memory JSON.
fn first_logical_id(prompt: &str) -> Option<String> {
    let key = "\"logicalId\":\"";
    let start = prompt.find(key)? + key.len();
    let end = prompt[start..].find('"')?;
    Some(prompt[start..start + end].to_owned())
}

/// Mock model: chats normally; while dreaming it reads the transcript and edits memory.
async fn mock_model(
    dream_calls: Arc<AtomicUsize>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    let system = text_of(&body, "system");
    if system.contains(GREETING_HINT_MARKER) {
        return sse_text("你好，我是新来的助手。");
    }
    if system.contains("<<BOTSEAT_MEMORY_EXTRACTION>>") {
        return sse_text("NONE");
    }
    if !system.contains(DREAM_MARKER) {
        return sse_text(CHAT_REPLY);
    }
    if body["messages"]
        .as_array()
        .is_some_and(|m| m.iter().any(|x| x["role"] == "tool"))
    {
        return sse_text(DREAM_JOURNAL);
    }
    dream_calls.fetch_add(1, Ordering::SeqCst);
    let prompt = text_of(&body, "user");
    let tools: Vec<String> = body["tools"]
        .as_array()
        .map(|t| {
            t.iter()
                .filter_map(|x| x["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        tools.contains(&"memory_write".to_owned()),
        "dream tools: {tools:?}"
    );
    assert!(tools.contains(&"memory_retire".to_owned()));
    if prompt.contains("龙井") {
        let lid = first_logical_id(&prompt).expect("memory JSON in dream prompt");
        return sse_tools(&[
            (
                "call_w2",
                "memory_write",
                json!({"fact":"主人最喜欢喝龙井茶","tier":"profile","reason":"12/24 私聊"}),
            ),
            (
                "call_r1",
                "memory_retire",
                json!({"logicalId": lid, "reason":"被新对话取代"}),
            ),
        ]);
    }
    if prompt.contains("搬到杭州") {
        assert!(
            prompt.contains("Owner: 我上周搬到杭州了"),
            "transcript missing: {prompt}"
        );
        return sse_tools(&[(
            "call_w1",
            "memory_write",
            json!({"fact":"主人住在杭州（2026-12 搬入）","tier":"profile","reason":"私聊"}),
        )]);
    }
    sse_text(DREAM_JOURNAL)
}

async fn start_daemon(db_url: &str, tmp: &TempDir, llm: &str) -> (Child, reqwest::Client, String) {
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", db_url)
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SERVER_KIND", "personal")
        .env("BOTSEAT_SANDBOX_PROVIDER", "none")
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_AUTH_SECRET", "dream-e2e-secret-32-bytes-long!!")
        .env_remove("BOTSEAT_CONTROL_TOKEN")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(r) = client.get(format!("{base}/api/v0/health")).send().await
            && r.status().is_success()
        {
            break;
        }
        assert!(Instant::now() < deadline, "daemon not healthy");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let added: Value = client
        .post(format!("{base}/api/v0/inference-providers"))
        .json(&json!({"name":"Dream Mock","apiFormat":"openai-completions","baseUrl":format!("{llm}/v1"),"apiKey":"sk-dream"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid = added["provider"]["id"]
        .as_str()
        .or_else(|| added["id"].as_str())
        .unwrap()
        .to_owned();
    let saved = client
        .patch(format!("{base}/api/v0/server-settings/inference"))
        .json(&json!({"providerId": pid, "modelId": "gpt-dream", "reasoning": "off"}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), reqwest::StatusCode::OK);
    (child, client, base)
}

async fn get_json(client: &reqwest::Client, url: String) -> Value {
    client.get(url).send().await.unwrap().json().await.unwrap()
}

async fn chat(client: &reqwest::Client, api: &str, dm: &str, text: &str) {
    let before = get_json(client, format!("{api}/channels/{dm}")).await["messages"]
        .as_array()
        .map(|m| m.iter().filter(|x| x["content"] == CHAT_REPLY).count())
        .unwrap_or(0);
    client
        .post(format!("{api}/channels/{dm}/messages"))
        .json(&json!({ "content": text }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let n = get_json(client, format!("{api}/channels/{dm}")).await["messages"]
            .as_array()
            .map(|m| m.iter().filter(|x| x["content"] == CHAT_REPLY).count())
            .unwrap_or(0);
        if n > before {
            return;
        }
        assert!(Instant::now() < deadline, "bot did not reply to '{text}'");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Trigger "dream now" and wait until a new dream reaches a terminal state.
async fn dream_now(client: &reqwest::Client, api: &str, bot: &str, known: usize) -> Value {
    let resp = client
        .post(format!("{api}/bots/{bot}/memory-curation/run"))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "run status {}", resp.status());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let dreams = get_json(client, format!("{api}/bots/{bot}/dreams")).await["dreams"].clone();
        let list = dreams.as_array().cloned().unwrap_or_default();
        if list.len() > known && list[0]["status"] != "running" {
            return list[0].clone();
        }
        assert!(Instant::now() < deadline, "dream did not finish: {dreams}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn memories(client: &reqwest::Client, api: &str, bot: &str) -> Vec<String> {
    let v = get_json(client, format!("{api}/bots/{bot}/memories")).await;
    let list = v["memories"]
        .as_array()
        .or_else(|| v["items"].as_array())
        .cloned()
        .unwrap_or_default();
    list.iter()
        .filter_map(|m| {
            m["fact"]
                .as_str()
                .or_else(|| m["content"].as_str())
                .map(str::to_owned)
        })
        .collect()
}

#[tokio::test]
async fn dreaming_reviews_conversations_and_organizes_memory_edits_end_to_end() {
    let db_url = isolated_db().await;
    let tmp = TempDir::new().unwrap();
    let dream_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&dream_calls);
    let llm = start_mock_http(Router::new().route(
        "/v1/chat/completions",
        post(move |body| mock_model(Arc::clone(&calls), body)),
    ))
    .await;
    let (child, client, base) = start_daemon(&db_url, &tmp, &llm).await;
    let api = format!("{base}/api/v0");

    let bot: Value = client
        .post(format!("{api}/bots"))
        .json(&json!({"name":"雪兔"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot_id = bot["bot"]["id"].as_str().unwrap().to_owned();
    let dm = bot["dmChannelId"].as_str().unwrap().to_owned();

    // Defaults: dreaming on, auto-apply, nothing dreamt yet.
    let cfg =
        get_json(&client, format!("{api}/bots/{bot_id}/memory-curation")).await["curation"].clone();
    assert_eq!(cfg["applyMode"], "auto");
    assert!(cfg["lastDream"].is_null());
    assert!(memories(&client, &api, &bot_id).await.is_empty());

    // 1. Auto dream over a real conversation with zero memories.
    chat(&client, &api, &dm, "我上周搬到杭州了").await;
    let d1 = dream_now(&client, &api, &bot_id, 0).await;
    assert_eq!(d1["status"], "completed", "{d1}");
    assert_eq!(d1["trigger"], "manual");
    assert_eq!(d1["applyMode"], "auto");
    assert_eq!(d1["sessionsReviewed"], 1);
    assert!(d1["messagesReviewed"].as_i64().unwrap() >= 2);
    assert_eq!(d1["summary"], DREAM_JOURNAL);
    assert_eq!(d1["operations"][0]["action"], "add");
    assert_eq!(d1["operations"][0]["status"], "applied");
    let pre_snapshot = d1["preSnapshotId"]
        .as_str()
        .expect("pre-dream snapshot")
        .to_owned();
    assert!(d1["preSnapshotExpiresAt"].is_string());
    assert_eq!(
        memories(&client, &api, &bot_id).await,
        vec!["主人住在杭州（2026-12 搬入）"]
    );
    let cfg =
        get_json(&client, format!("{api}/bots/{bot_id}/memory-curation")).await["curation"].clone();
    assert_eq!(cfg["lastStatus"], "completed");
    assert_eq!(cfg["lastDream"]["id"], d1["id"]);

    // Nothing new => skipped without calling the model.
    let calls_before = dream_calls.load(Ordering::SeqCst);
    let skipped: Value = client
        .post(format!("{api}/bots/{bot_id}/memory-curation/run"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(skipped["status"], "skipped");
    assert_eq!(skipped["skipReason"], "no_new_material");
    assert_eq!(dream_calls.load(Ordering::SeqCst), calls_before);

    // 2. Review mode: proposals wait for the owner.
    let patched: Value = client
        .patch(format!("{api}/bots/{bot_id}/memory-curation"))
        .json(&json!({"applyMode":"review"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["curation"]["applyMode"], "review");
    let bad = client
        .patch(format!("{api}/bots/{bot_id}/memory-curation"))
        .json(&json!({"applyMode":"sometimes"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);

    chat(&client, &api, &dm, "其实我最喜欢喝龙井").await;
    let d2 = dream_now(&client, &api, &bot_id, 1).await;
    assert_eq!(d2["applyMode"], "review");
    assert_eq!(d2["review"], "pending", "{d2}");
    assert_eq!(d2["operations"].as_array().unwrap().len(), 2);
    assert!(
        d2["operations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["status"] == "proposed")
    );
    assert_eq!(d2["operations"][1]["fact"], "主人住在杭州（2026-12 搬入）");
    assert_eq!(
        memories(&client, &api, &bot_id).await.len(),
        1,
        "proposals must not apply"
    );
    let cfg =
        get_json(&client, format!("{api}/bots/{bot_id}/memory-curation")).await["curation"].clone();
    assert_eq!(cfg["pendingReviewRunId"], d2["id"]);
    let d2_id = d2["id"].as_str().unwrap();

    let reviewed: Value = client
        .post(format!("{api}/bots/{bot_id}/dreams/{d2_id}/review"))
        .json(&json!({"decision":"apply","operationIds":["op-1"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reviewed["dream"]["review"], "applied");
    assert_eq!(reviewed["dream"]["operations"][0]["status"], "applied");
    assert_eq!(reviewed["dream"]["operations"][1]["status"], "discarded");
    assert!(reviewed["curation"]["pendingReviewRunId"].is_null());
    let mut facts = memories(&client, &api, &bot_id).await;
    facts.sort();
    assert_eq!(
        facts,
        vec!["主人住在杭州（2026-12 搬入）", "主人最喜欢喝龙井茶"]
    );
    let again = client
        .post(format!("{api}/bots/{bot_id}/dreams/{d2_id}/review"))
        .json(&json!({"decision":"discard"}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), reqwest::StatusCode::CONFLICT);
    let detail = get_json(&client, format!("{api}/bots/{bot_id}/dreams/{d2_id}")).await;
    assert_eq!(detail["dream"]["review"], "applied");

    // 3. Discarding a whole dream leaves memory untouched.
    chat(&client, &api, &dm, "龙井要明前的").await;
    let d3 = dream_now(&client, &api, &bot_id, 2).await;
    assert_eq!(d3["review"], "pending", "{d3}");
    let d3_id = d3["id"].as_str().unwrap();
    let discarded: Value = client
        .post(format!("{api}/bots/{bot_id}/dreams/{d3_id}/review"))
        .json(&json!({"decision":"discard"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(discarded["dream"]["review"], "discarded");
    assert!(
        discarded["dream"]["operations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["status"] == "discarded")
    );
    assert_eq!(memories(&client, &api, &bot_id).await.len(), 2);

    // 4. Undo the first (auto) dream through its pre-dream snapshot.
    let restored = client
        .post(format!(
            "{api}/bots/{bot_id}/memory-snapshots/{pre_snapshot}/restore"
        ))
        .send()
        .await
        .unwrap();
    assert!(
        restored.status().is_success(),
        "restore {}",
        restored.status()
    );
    assert!(memories(&client, &api, &bot_id).await.is_empty());

    let journal = get_json(&client, format!("{api}/bots/{bot_id}/dreams")).await["dreams"].clone();
    assert_eq!(journal.as_array().unwrap().len(), 3);
    shutdown(child).await;
}

async fn shutdown(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
}
