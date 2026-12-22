//! Blackbox tests for `botseat-worker-init` Fail-Closed enterprise DB guard,
//! `botseat-daemon owner-credentials` stdin JSON CLI, `--role=all|server|worker`,
//! and clean `SIGTERM` graceful shutdown (`FP-017`, `FP-018`).

use std::io::Write;
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use botseat_db::{PgPoolFactory, validate_test_database_url};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;
use uuid::Uuid;

fn daemon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat-daemon")
}

fn worker_init_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat-worker-init")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

async fn create_isolated_db_url() -> String {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_bb_lc_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = Url::parse(&base_url).unwrap();
    parsed.set_path(&format!("/{db_name}"));
    parsed.to_string()
}

#[test]
fn worker_init_fails_closed_on_enterprise_signal_without_external_db_never_touching_pgdata() {
    for (k, v) in [
        ("BOTSEAT_SERVER_KIND", "enterprise_employee_instance"),
        ("BOTSEAT_HUB_URL", "https://hub.example.com"),
        ("BOTSEAT_ENTERPRISE_ID", "ent-001"),
        ("BOTSEAT_HUB_INSTANCE_TOKEN", "inst-tok-001"),
    ] {
        let pg_dir = TempDir::new().unwrap();
        let asset_dir = TempDir::new().unwrap();

        let output = Command::new(worker_init_bin())
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("PGDATA", pg_dir.path())
            .env("BOTSEAT_ASSET_DIR", asset_dir.path())
            .env(k, v)
            .output()
            .expect("spawn botseat-worker-init");

        assert!(
            !output.status.success(),
            "enterprise signal {k}={v} without DATABASE_URL must exit non-zero"
        );
        assert!(
            !pg_dir.path().join("PG_VERSION").exists(),
            "Fail-Closed must NEVER initialize /data/postgres"
        );
    }
}

#[tokio::test]
async fn daemon_roles_owner_credentials_stdin_and_sigterm_graceful_exit() {
    let db_url = create_isolated_db_url().await;
    let asset_dir = TempDir::new().unwrap();

    // 1. `botseat-daemon owner-credentials` reads JSON strictly from stdin
    let mut oc_child = Command::new(daemon_bin())
        .arg("owner-credentials")
        .env("DATABASE_URL", &db_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn owner-credentials");
    oc_child
        .stdin
        .take()
        .unwrap()
        .write_all(
            json!({
                "operation": "setup",
                "username": "bbowner",
                "password": "BlackboxPass123!"
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
    let oc_out = oc_child.wait_with_output().unwrap();
    assert!(
        oc_out.status.success(),
        "owner-credentials failed: {}",
        String::from_utf8_lossy(&oc_out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&oc_out.stdout).unwrap();
    assert_eq!(parsed["username"], "bbowner");

    // 2. Start `botseat-daemon --role=all`, verify `/api/v0/health` becomes 200 ready quickly, then SIGTERM
    let port = free_port();
    let started = Instant::now();
    let mut daemon = Command::new(daemon_bin())
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port.to_string())
        .env("BOTSEAT_ASSET_DIR", asset_dir.path())
        .env("BOTSEAT_CONTROL_TOKEN", "bb-ctrl-token")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn botseat-daemon --role=all");

    let client = reqwest::Client::new();
    let health_url = format!("http://127.0.0.1:{port}/api/v0/health");
    let mut ready = false;
    for _ in 0..80 {
        if let Ok(resp) = client.get(&health_url).send().await
            && resp.status().is_success()
        {
            let body: Value = resp.json().await.unwrap();
            assert_eq!(body["status"], "ready");
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon --role=all failed to become healthy");
    let cold_start = started.elapsed();
    assert!(
        cold_start < Duration::from_secs(5),
        "cold start took too long: {cold_start:?}"
    );

    // Send SIGTERM and verify clean exit 0
    #[cfg(unix)]
    unsafe {
        libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM);
    }
    let exit_status = daemon.wait().unwrap();
    assert!(
        exit_status.success(),
        "daemon --role=all should exit 0 on SIGTERM, got {exit_status}"
    );

    // 3. Verify `--role=worker` starts cleanly and exits 0 on SIGTERM
    let mut worker_only = Command::new(daemon_bin())
        .arg("--role=worker")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_ASSET_DIR", asset_dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn botseat-daemon --role=worker");
    tokio::time::sleep(Duration::from_millis(400)).await;
    #[cfg(unix)]
    unsafe {
        libc::kill(worker_only.id() as libc::pid_t, libc::SIGTERM);
    }
    assert!(worker_only.wait().unwrap().success());

    // 4. Verify `--role=server` starts cleanly, serves `/health`, and exits 0 on SIGTERM
    let port2 = free_port();
    let mut server_only = Command::new(daemon_bin())
        .arg("--role=server")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_DB_MODE", "external")
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", port2.to_string())
        .env("BOTSEAT_ASSET_DIR", asset_dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn botseat-daemon --role=server");
    let health_url2 = format!("http://127.0.0.1:{port2}/health");
    let mut ready2 = false;
    for _ in 0..80 {
        if let Ok(resp) = client.get(&health_url2).send().await
            && resp.status().is_success()
        {
            ready2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready2, "daemon --role=server failed to serve /health");
    #[cfg(unix)]
    unsafe {
        libc::kill(server_only.id() as libc::pid_t, libc::SIGTERM);
    }
    assert!(server_only.wait().unwrap().success());
}
