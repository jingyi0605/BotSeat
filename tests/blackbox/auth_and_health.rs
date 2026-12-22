//! Blackbox E2E tests for authentication (`test:auth:e2e` parity) and health chaos
//! (`test:health:chaos` parity) against a real running `botseat-daemon` TCP process.

use std::io::Write;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use botseat_db::{PgPoolFactory, validate_test_database_url};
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
    let db_name = format!("botseat_test_bb_ah_{}", &suffix[..10]);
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
async fn blackbox_auth_e2e_and_health_chaos_recovery() {
    let db_url = create_isolated_db_url().await;
    let asset_dir = TempDir::new().unwrap();

    // Start mock computer HTTP health server we can flip healthy <-> unavailable
    let computer_up = Arc::new(AtomicBool::new(true));
    let comp_router = Router::new()
        .route(
            "/health",
            get(|State(up): State<Arc<AtomicBool>>| async move {
                if up.load(Ordering::SeqCst) {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        )
        .with_state(computer_up.clone());
    let comp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let comp_addr = comp_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(comp_listener, comp_router).await;
    });

    // Seed owner via stdin JSON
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
            json!({"operation": "setup", "username": "e2eowner", "password": "InitialPass123!"})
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
            .env("BOTSEAT_CONTROL_TOKEN", "e2e-ctrl-secret")
            .env("BOTSEAT_COMPUTER_URL", format!("http://{comp_addr}"))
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
    assert!(ready, "daemon failed to become healthy");

    // 1. Health Chaos: bring computer down -> wait >2s cache TTL -> /api/v0/health returns 503 degraded
    computer_up.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let deg = client
        .get(format!("{base}/api/v0/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(deg.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    let dj: Value = deg.json().await.unwrap();
    assert_eq!(dj["status"], "degraded");
    assert_eq!(dj["runtime"]["computer"], "unavailable");

    // Recover computer -> wait >2s cache TTL -> returns 200 ready
    computer_up.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let rec = client
        .get(format!("{base}/api/v0/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(rec.status(), reqwest::StatusCode::OK);

    // 2. Auth E2E: unauthenticated 401 -> login -> bootstrap + update auth -> password change revokes all sessions
    let unauth = client
        .get(format!("{base}/api/v0/client-bootstrap"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    let login = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"username": "e2eowner", "password": "InitialPass123!"}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), reqwest::StatusCode::OK);
    let cookie = login
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let token = login.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();

    // Bootstrap succeeds with Server-Timing
    let boot = client
        .get(format!("{base}/api/v0/client-bootstrap"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(boot.status(), reqwest::StatusCode::OK);
    assert!(boot.headers().contains_key("server-timing"));

    // Cookie-only POST /api/v0/system/update returns 403 update_auth_required; Bearer returns 202
    let upd_cookie = client
        .post(format!("{base}/api/v0/system/update"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(upd_cookie.status(), reqwest::StatusCode::FORBIDDEN);

    let upd_bearer = client
        .post(format!("{base}/api/v0/system/update"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(upd_bearer.status(), reqwest::StatusCode::ACCEPTED);

    // Password change via `owner-credentials` revokes existing Bearer token immediately
    let mut oc2 = Command::new(daemon_bin())
        .arg("owner-credentials")
        .env("DATABASE_URL", &db_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    oc2.stdin
        .take()
        .unwrap()
        .write_all(
            json!({"operation": "update", "password": "RotatedPass456!"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(oc2.wait().unwrap().success());

    let revoked = client
        .get(format!("{base}/api/v0/client-bootstrap"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Internal control-plane token check
    let bad_int = client
        .get(format!("{base}/api/internal/busy-bots"))
        .bearer_auth("wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_int.status(), reqwest::StatusCode::UNAUTHORIZED);

    let ok_int = client
        .get(format!("{base}/api/internal/busy-bots"))
        .bearer_auth("e2e-ctrl-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(ok_int.status(), reqwest::StatusCode::OK);
}
