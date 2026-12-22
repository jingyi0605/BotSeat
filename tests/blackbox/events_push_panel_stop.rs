//! Full end-to-end blackbox test exercising SSE/Long-Poll, SHA-256 Range assets, full-text search,
//! push presence & read watermarks, activity panel masking & approvals, stop endpoints, and settings
//! over real TCP sockets against a live `botseat-daemon --role=all` process.

use std::io::Write;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use botseat_core::ids::new_uuid_v7;
use botseat_db::{PgPoolFactory, encrypt_secret, validate_test_database_url};
use chrono::Utc;
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;
use uuid::Uuid;

fn daemon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat-daemon")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM);
        }
        let _ = self.0.wait();
    }
}

async fn create_isolated_db_url() -> String {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_bb_ep_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    parsed.to_string()
}

#[tokio::test]
async fn blackbox_events_assets_search_push_panel_stop_and_settings() {
    let db_url = create_isolated_db_url().await;
    let asset_dir = TempDir::new().unwrap();
    let auth_secret = "blackbox-shared-auth-secret-32bytes!";

    let mut oc = Command::new(daemon_bin())
        .arg("owner-credentials")
        .env("DATABASE_URL", &db_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    oc.stdin
        .take()
        .unwrap()
        .write_all(
            json!({"operation": "setup", "username": "fullowner", "password": "FullPass123!"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(oc.wait().unwrap().success());

    let port = free_port();
    let base = format!("http://127.0.0.1:{port}");
    let _guard = ChildGuard(
        Command::new(daemon_bin())
            .arg("--role=all")
            .env("DATABASE_URL", &db_url)
            .env("BOTSEAT_DB_MODE", "external")
            .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
            .env("BOTSEAT_PORT", port.to_string())
            .env("BOTSEAT_ASSET_DIR", asset_dir.path())
            .env("BOTSEAT_AUTH_SECRET", auth_secret)
            .env("BOTSEAT_LOCATION_ENABLED", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    let client = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..80 {
        if let Ok(r) = client.get(format!("{base}/api/v0/health")).send().await
            && r.status() == reqwest::StatusCode::OK
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon failed to become ready");

    // Login
    let login = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"username": "fullowner", "password": "FullPass123!"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap().to_owned();
    let owner_id = login["user"]["id"].as_str().unwrap().to_owned();

    // 1. Assets upload + dedupe + Range 206 + security headers
    let payload_bytes = b"Blackbox asset payload bytes 0123456789";
    let up = client
        .post(format!("{base}/api/v0/assets"))
        .bearer_auth(&token)
        .header("content-type", "text/plain")
        .header("x-file-name", "notes.txt")
        .body(payload_bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(up.status(), reqwest::StatusCode::CREATED);
    let sha = up.json::<Value>().await.unwrap()["sha256"]
        .as_str()
        .unwrap()
        .to_owned();

    let dl = client
        .get(format!("{base}/api/v0/assets/{sha}"))
        .bearer_auth(&token)
        .header("range", "bytes=0-7")
        .send()
        .await
        .unwrap();
    assert_eq!(dl.status(), reqwest::StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        dl.headers().get("content-security-policy").unwrap(),
        "sandbox; default-src 'none'"
    );
    assert_eq!(dl.bytes().await.unwrap().as_ref(), b"Blackbox");

    // 2. Seed bot, channel, search doc, secret, run, and approval in PG17
    let pool = PgPoolFactory::connect_test(&db_url).await.unwrap();
    let bot_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode)
        VALUES ($1, $2, 'BlackboxBot', 'active', 'done', 'personal', 'active', 'default_shared')
        "#,
    )
    .bind(bot_id)
    .bind(&owner_id)
    .execute(&pool)
    .await
    .unwrap();

    let group_id = new_uuid_v7();
    sqlx::query("INSERT INTO channels (id, kind, name) VALUES ($1, 'group', 'Ops')")
        .bind(group_id)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO search_documents (id, entity_type, entity_id, owner_id, bot_id, title, body) VALUES ($1, 'message', 'm-99', $2, $3, 'Incident-0916', 'Postmortem details')",
    )
    .bind(new_uuid_v7())
    .bind(&owner_id)
    .bind(bot_id)
    .execute(&pool)
    .await
    .unwrap();

    let secret_val = "BlackboxTopSecret_999";
    let enc = encrypt_secret(auth_secret.as_bytes(), secret_val.as_bytes()).unwrap();
    sqlx::query(
        "INSERT INTO process_secrets (owner_key, name, bot_id, protected, secret_enc) VALUES ('owner', 'API_TOKEN', $1, true, $2)",
    )
    .bind(bot_id)
    .bind(&enc)
    .execute(&pool)
    .await
    .unwrap();

    let run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status, result_summary) VALUES ($1, $2, $3, 'chat', 'queued', $4)",
    )
    .bind(run_id)
    .bind(bot_id)
    .bind(group_id)
    .bind(json!({"title": format!("Check {secret_val}")}))
    .execute(&pool)
    .await
    .unwrap();

    let approval_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO approval_requests (id, kind, owner_user_id, bot_id, run_id, status, request_payload) VALUES ($1, 'host_action', $2, $3, $4, 'pending', $5)",
    )
    .bind(approval_id)
    .bind(&owner_id)
    .bind(bot_id)
    .bind(run_id)
    .bind(json!({"title": "Restart service"}))
    .execute(&pool)
    .await
    .unwrap();

    // 3. Full-text search
    let search = client
        .get(format!("{base}/api/v0/search?q=Incident-0916&category=all"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(search.status(), reqwest::StatusCode::OK);
    let sj: Value = search.json().await.unwrap();
    assert_eq!(sj["results"].as_array().unwrap().len(), 1);

    // 4. Real TCP SSE subscription (`GET /api/v0/events`) + push presence (POST/PUT) + channel read
    let mut sse_resp = client
        .get(format!("{base}/api/v0/events?after=0"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(sse_resp.headers().get("x-accel-buffering").unwrap(), "no");
    let sse_first = tokio::time::timeout(Duration::from_secs(2), sse_resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(sse_first.as_ref(), b": connected\n\n");

    let pres_put = client
        .put(format!("{base}/api/v0/notification-presence"))
        .bearer_auth(&token)
        .json(&json!({
            "clientId": "mac-bb-1",
            "sequence": 1,
            "platform": "macos",
            "active": true,
            "idleSeconds": 10
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(pres_put.status(), reqwest::StatusCode::OK);
    assert!(pres_put.json::<Value>().await.unwrap()["macActiveUntil"].is_string());

    let read_res = client
        .post(format!("{base}/api/v0/channels/{group_id}/read"))
        .bearer_auth(&token)
        .json(&json!({"throughSequence": "0"}))
        .send()
        .await
        .unwrap();
    assert_eq!(read_res.status(), reqwest::StatusCode::OK);

    // Live TCP SSE stream must receive the `channel.read` product event in real time!
    let sse_event = tokio::time::timeout(Duration::from_secs(2), sse_resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let sse_event_text = String::from_utf8_lossy(&sse_event);
    assert!(sse_event_text.contains("event: product"));
    assert!(sse_event_text.contains("channel.read"));

    // Long-poll catches `channel.read`, and `cursor_ahead` triggers `snapshot.required`
    let poll = client
        .get(format!("{base}/api/v0/events/poll?after=0&waitMs=500"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(
        poll["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["topic"] == "channel.read")
    );

    let ahead = client
        .get(format!("{base}/api/v0/events/poll?after=999999&waitMs=0"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(ahead["events"][0]["topic"], "snapshot.required");
    assert_eq!(ahead["events"][0]["payload"]["reason"], "cursor_ahead");

    // 5. Activity Panel masking + approval idempotency
    let task_resp = client
        .get(format!("{base}/api/v0/activity/panel/tasks/{run_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(task_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        task_resp.headers().get("cache-control").unwrap(),
        "no-store"
    );
    let task_txt = task_resp.text().await.unwrap();
    assert!(!task_txt.contains(secret_val));
    assert!(task_txt.contains("********"));

    let approve = client
        .post(format!(
            "{base}/api/v0/activity/panel/approvals/{approval_id}/approve"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(approve["status"], "approved");
    assert_eq!(approve["idempotent"], false);

    // 6. Stop queued run via /api/v0/runs/:id/cancel
    let cancel = client
        .post(format!("{base}/api/v0/runs/{run_id}/cancel"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(cancel["ok"], true);
    assert_eq!(cancel["status"], "cancelled");

    // 7. Settings: time-zone & location sharing optimistic lock
    let tz = client
        .patch(format!("{base}/api/v0/time-zone"))
        .bearer_auth(&token)
        .json(&json!({"detectedTimeZone": "Asia/Shanghai"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(tz["timeZone"], "Asia/Shanghai");

    let loc = client
        .get(format!("{base}/api/v0/location"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let rev = loc["sharing"]["revision"].as_str().unwrap().to_owned();
    let en = client
        .put(format!("{base}/api/v0/location/sharing"))
        .bearer_auth(&token)
        .json(&json!({"enabled": true, "expectedRevision": rev}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let new_rev = en["sharing"]["revision"].as_str().unwrap().to_owned();
    let put_loc = client
        .put(format!("{base}/api/v0/location"))
        .bearer_auth(&token)
        .json(&json!({
            "fix": {"latitude": 39.9, "longitude": 116.4, "capturedAt": Utc::now().to_rfc3339(), "device": "computer"},
            "sharingRevision": new_rev
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_loc.status(), reqwest::StatusCode::OK);

    // 8. P2-15: Sign-out actively closes the live TCP SSE stream registered in LiveSessionRegistry
    let signout = client
        .post(format!("{base}/api/auth/sign-out"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(signout.status(), reqwest::StatusCode::OK);

    // Drain any buffered events; stream must reach EOF promptly after sign-out!
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(Some(_)) = sse_resp.chunk().await {}
    })
    .await;
    assert!(
        closed.is_ok(),
        "live TCP SSE stream must close promptly upon session sign-out"
    );
}
