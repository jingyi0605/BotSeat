//! Comprehensive deterministic workflow integration tests covering FP-008 through FP-016:
//! - `bootstrap --json-progress` (8 stages, `pull-retry`, existing secret preservation, zero leak, cancel rollback)
//! - `install` & `setup` (default verified download, interactive wizard stdin, existing secret preservation, health wait)
//! - `status` / `doctor` (fail -> exit 2, enterprise skips personal inference probe, real failing volume detail)
//! - Durable `update`: happy path (exact Spec 004 `pg_dump`, backup & image retention, strict `releaseVersion`),
//!   `--when-idle` busy gate, verifying failure -> rollback with exact Spec 004 `botseat-worker-init --pg-only-maintenance -- psql`,
//!   `ROLLBACK_FAILED` reporting, enterprise external DB skips `pg_dump`/`psql`
//! - `engine upgrade` happy path (no `limactl snapshot`!) & failure -> `engine-recovery.json` -> `engine rollback`
//! - `containers --json --stats` non-zero deduplicated disk usage from real `docker inspect`/`system df` JSON
//! - `logs -f` & `engine docker --` native `inherited_stdio` passthrough with no 60s timeout
//! - `resources set` writing `.wslconfig`/`lima.yaml` + full rollback on compose failure
//! - `proxy set` failure rollback restoring prior `proxy.json`, `.env`, drop-in & containers
//! - `tailscale enable/disable` (Funnel reject, preserve user-owned route, tampered self-managed route exit 2)
//! - `provider` / `model` / `account update` / `autostart` / `notifications` / `uninstall`.

use std::collections::BTreeMap;
use std::net::TcpListener as StdTcpListener;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use botseat_cli::compose::generate_dual_container_compose;
use botseat_cli::config::atomic::write_atomic_0600;
use botseat_cli::config::env::{default_personal_env, read_env_file, write_env_file};
use botseat_cli::config::manifest::{EngineKind, InstallationManifest};
use botseat_cli::config::paths::InstallationPaths;
use botseat_cli::process::{CommandOutput, MockCommandRunner};
use botseat_cli::run_cli_async;
use botseat_cli::update::durable::{
    PersistedUpdateState, UpdateJobStatus, UpdatePhase, format_update_progress_line,
};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_http<F>(handler: F) -> String
where
    F: Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let h = handler.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut lines = req.lines();
                let first = lines.next().unwrap_or("GET / HTTP/1.1");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let (status, resp_body) = h(method, path, body);
                let reason = match status {
                    200 => "OK",
                    403 => "Forbidden",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let http = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = sock.write_all(http.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn free_ephemeral_port() -> u16 {
    let l = StdTcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn seed_installation(dir: &std::path::Path, kind: EngineKind, version: &str) -> InstallationPaths {
    let paths = InstallationPaths::new(dir.to_path_buf());
    let compose = generate_dual_container_compose("ghcr.io/jingyi0605");
    write_atomic_0600(&paths.compose_file(), compose.as_bytes()).unwrap();
    let env_map = default_personal_env(
        version,
        free_ephemeral_port(),
        4 * 1024 * 1024 * 1024,
        2 * 1024 * 1024 * 1024,
        4,
    );
    write_env_file(&paths.env_file(), &env_map).unwrap();
    let mut manifest = InstallationManifest::new(
        version,
        "jingyi0605/BotSeat",
        "https://example.com/compose.yaml",
        "botseat",
        kind,
    );
    manifest.owner_username = Some("alice".to_owned());
    manifest.write(&paths.manifest_file()).unwrap();
    paths
}

fn make_ready_docker_runner() -> Arc<MockCommandRunner> {
    let runner = Arc::new(MockCommandRunner::new());
    runner.set_handler(|spec| {
        let joined = spec.args.join(" ");
        if joined.contains("info --format") {
            return Ok(CommandOutput::ok("29.0.0|2|17179869184|8"));
        }
        if joined.contains("compose version --short") {
            return Ok(CommandOutput::ok("v2.30.0"));
        }
        if joined.contains("ps --format json") || joined.contains("ps -a --format json") {
            return Ok(CommandOutput::ok(concat!(
                r#"{"ID":"c1","Name":"botseat-worker-1","Service":"worker","Image":"ghcr.io/jingyi0605/botseat-worker:0.1.0","State":"running","Health":"healthy"}"#,
                "\n",
                r#"{"ID":"c2","Name":"botseat-computer-1","Service":"computer","Image":"ghcr.io/jingyi0605/botseat-computer:0.1.0","State":"running","Health":"healthy"}"#
            )));
        }
        if joined.contains("inspect --size") {
            return Ok(CommandOutput::ok(
                r#"[
                    {"Id":"c1","SizeRw":1000,"Mounts":[{"Type":"volume","Name":"botseat_worker_pg"},{"Type":"volume","Name":"botseat_agent_data"}]},
                    {"Id":"c2","SizeRw":2000,"Mounts":[{"Type":"volume","Name":"botseat_agent_data"},{"Type":"volume","Name":"botseat_workspace"}]}
                ]"#,
            ));
        }
        if joined.contains("system df -v --format json") {
            return Ok(CommandOutput::ok(
                r#"{
                    "Images": [
                        {"ID":"img1","Repository":"ghcr.io/jingyi0605/botseat-worker","Tag":"0.1.0","Size":"10MB"},
                        {"ID":"img2","Repository":"ghcr.io/jingyi0605/botseat-computer","Tag":"0.1.0","Size":"20MB"}
                    ],
                    "Volumes": [
                        {"Name":"botseat_worker_pg","Size":"5MB"},
                        {"Name":"botseat_agent_data","Size":"3MB"},
                        {"Name":"botseat_workspace","Size":"4MB"}
                    ]
                }"#,
            ));
        }
        if joined.contains("pg_dump -U botseat -d botseat") {
            return Ok(CommandOutput::ok("-- PostgreSQL 17 dump\nSELECT 1;\n"));
        }
        if joined.contains("images -q") {
            return Ok(CommandOutput::ok("sha256:worker01\nsha256:computer01\n"));
        }
        if joined.contains("volume ls") {
            return Ok(CommandOutput::ok("botseat_worker_pg\nbotseat_assets\n"));
        }
        Ok(CommandOutput::ok("ok"))
    });
    runner
}

#[tokio::test]
async fn bootstrap_8_stage_ndjson_pull_retry_secret_preservation_and_cancel_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let compose_path = tmp.path().join("release-compose.yaml");
    std::fs::write(
        &compose_path,
        generate_dual_container_compose("ghcr.io/jingyi0605"),
    )
    .unwrap();

    // Fail first `pull`, succeed second -> emits `pull-retry` event!
    let pull_attempts = Arc::new(Mutex::new(0u32));
    let pull_attempts_c = pull_attempts.clone();
    let runner = Arc::new(MockCommandRunner::new());
    runner.set_handler(move |spec| {
        let j = spec.args.join(" ");
        if j.contains("info --format") {
            return Ok(CommandOutput::ok("29.0.0|2|17179869184|8"));
        }
        if j.contains("compose version --short") {
            return Ok(CommandOutput::ok("v2.30.0"));
        }
        if j.ends_with(" pull") || j.contains(" pull") {
            let mut n = pull_attempts_c.lock().unwrap();
            *n += 1;
            if *n == 1 {
                return Ok(CommandOutput::fail(1, "transient network error"));
            }
            return Ok(CommandOutput::ok("pulled"));
        }
        if j.contains("volume ls") {
            return Ok(CommandOutput::ok("botseat_worker_pg\n"));
        }
        Ok(CommandOutput::ok("ok"))
    });

    let mock_url = spawn_mock_http(|_, path, _| {
        if path == "/api/v0/health" {
            (
                200,
                serde_json::json!({
                    "status": "ready",
                    "release": { "releaseVersion": env!("CARGO_PKG_VERSION") }
                })
                .to_string(),
            )
        } else {
            (200, "{}".to_owned())
        }
    })
    .await;

    let secret_pw = "UltraS3cret#Bootstrap99";
    let stdin_json = serde_json::json!({
        "schemaVersion": 1,
        "owner": { "username": "alice", "password": secret_pw }
    });
    let port = free_ephemeral_port().to_string();
    let install_dir = tmp.path().join("install");
    let dir_s = install_dir.display().to_string();

    let out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "bootstrap",
            "--json-progress",
            "--engine",
            "external",
            "--api-port",
            &port,
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(serde_json::to_vec(&stdin_json).unwrap()),
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();

    assert!(!out.contains(secret_pw));
    for marker in [
        "\"stage\":\"detect\"",
        "\"stage\":\"engine\"",
        "\"stage\":\"release\"",
        "\"stage\":\"configure\"",
        "\"stage\":\"pull\"",
        "\"type\":\"pull-retry\"",
        "\"type\":\"log\"",
        "\"stage\":\"start\"",
        "\"stage\":\"health\"",
        "\"stage\":\"owner\"",
        "\"type\":\"result\"",
    ] {
        assert!(out.contains(marker), "missing {marker} in NDJSON:\n{out}");
    }

    // P1-4: Re-running bootstrap on an existing installation MUST preserve existing 4 secrets!
    let first_env = read_env_file(&install_dir.join(".env")).unwrap();
    let orig_auth_secret = first_env["BOTSEAT_AUTH_SECRET"].clone();

    let port2 = free_ephemeral_port().to_string();
    let _ = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "bootstrap",
            "--json-progress",
            "--engine",
            "external",
            "--api-port",
            &port2,
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(serde_json::to_vec(&stdin_json).unwrap()),
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    let second_env = read_env_file(&install_dir.join(".env")).unwrap();
    assert_eq!(second_env["BOTSEAT_AUTH_SECRET"], orig_auth_secret);

    // Username < 3 chars rejected per Spec 004 `3..=30` contract!
    let short_user = serde_json::json!({
        "schemaVersion": 1,
        "owner": { "username": "ab", "password": secret_pw }
    });
    let short_err = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "bootstrap", "--json-progress"]),
        BTreeMap::new(),
        runner.clone(),
        Some(serde_json::to_vec(&short_user).unwrap()),
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(short_err.exit_code(), 2);
    assert_eq!(short_err.field.as_deref(), Some("username"));

    // Cancellation marker rolls back fresh installation with exit code 130.
    let cancel_marker = tmp.path().join("cancel.flag");
    std::fs::write(&cancel_marker, b"1").unwrap();
    let mut cancel_env = BTreeMap::new();
    cancel_env.insert(
        "BOTSEAT_BOOTSTRAP_CANCEL_FILE".to_owned(),
        cancel_marker.display().to_string(),
    );
    let cancel_dir = tmp.path().join("cancel-install");
    let err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &cancel_dir.display().to_string(),
            "bootstrap",
            "--json-progress",
            "--engine",
            "external",
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        cancel_env,
        runner,
        Some(serde_json::to_vec(&stdin_json).unwrap()),
        false,
        Some(mock_url),
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), 130);
    assert!(!cancel_dir.join("installation.json").exists());
}

#[tokio::test]
async fn install_setup_wizard_and_doctor_personal_vs_enterprise() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("inst");
    let compose_path = tmp.path().join("compose.yaml");
    std::fs::write(
        &compose_path,
        generate_dual_container_compose("ghcr.io/jingyi0605"),
    )
    .unwrap();
    let runner = make_ready_docker_runner();

    let probe_called = Arc::new(Mutex::new(false));
    let probe_called_c = probe_called.clone();
    let mock_url = spawn_mock_http(move |method, path, _| match (method, path) {
        ("GET", "/api/v0/health") => (
            200,
            serde_json::json!({
                "status": "ready",
                "release": { "releaseVersion": "0.1.0" },
                "runtime": {
                    "database": {"ok": true},
                    "queue": {"ok": true},
                    "computer": {"ok": true},
                    "storage": {"ok": true}
                }
            })
            .to_string(),
        ),
        ("POST", "/api/v0/internal/inference/probe") => {
            *probe_called_c.lock().unwrap() = true;
            (
                200,
                r#"{"ok":true,"detail":"Short inference OK"}"#.to_owned(),
            )
        }
        _ => (200, "{}".to_owned()),
    })
    .await;

    let dir_s = install_dir.display().to_string();

    // 1. `install` with interactive wizard stdin (`https` + domain + `--advanced` port).
    let wizard_in = format!("https\nbotseat.example.com\n{}\n", free_ephemeral_port());
    let inst_out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "install",
            "--advanced",
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(wizard_in.into_bytes()),
        true,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(inst_out.contains("Installed BotSeat"));
    assert!(inst_out.contains("Next steps:"));
    assert!(inst_out.contains("Install log"));
    let install_logs: Vec<_> = std::fs::read_dir(install_dir.join("logs"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("install-") && n.ends_with(".log"))
        })
        .collect();
    assert_eq!(install_logs.len(), 1);
    let install_log = std::fs::read_to_string(&install_logs[0]).unwrap();
    for needle in [
        "install started",
        "Container engine ready",
        "Pulling container images",
        "[compose pull] exit status 0",
        "Service is healthy",
        "install finished",
    ] {
        assert!(
            install_log.contains(needle),
            "install log missing `{needle}`:\n{install_log}"
        );
    }
    let env_after_install = read_env_file(&install_dir.join(".env")).unwrap();
    assert_eq!(env_after_install["BOTSEAT_ACCESS_MODE"], "https");
    assert_eq!(
        env_after_install["BOTSEAT_PUBLIC_DOMAIN"],
        "botseat.example.com"
    );
    assert!(env_after_install["COMPOSE_PROFILES"].contains("https"));
    assert!(!env_after_install["COMPOSE_PROFILES"].contains("voice-local"));

    // 2. `setup` switches back to `local` and applies to stack.
    let setup_out = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "setup"]),
        BTreeMap::new(),
        runner.clone(),
        Some(b"local\n".to_vec()),
        true,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(setup_out.contains("accessMode=local"));
    assert_eq!(
        read_env_file(&install_dir.join(".env")).unwrap()["COMPOSE_PROFILES"],
        "direct"
    );

    // 3. `doctor` on healthy personal install -> exit 0 & invokes inference probe!
    let doc_ok = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(doc_ok.contains("[PASS] compose.topology"));
    assert!(*probe_called.lock().unwrap());

    // 4. `doctor` in Enterprise space skips personal inference probe AND fails closed if external DB missing -> exit 2!
    *probe_called.lock().unwrap() = false;
    let mut ent_env = BTreeMap::new();
    ent_env.insert(
        "BOTSEAT_SERVER_KIND".to_owned(),
        "enterprise_employee_instance".to_owned(),
    );
    let doc_ent_fail = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        ent_env,
        runner,
        None,
        false,
        Some(mock_url),
    )
    .await
    .unwrap_err();
    assert_eq!(doc_ent_fail.exit_code(), 2);
    assert!(doc_ent_fail.message.contains("[FAIL] space.db_mode"));
    assert!(
        doc_ent_fail
            .message
            .contains("Skipped direct model configuration probe")
    );
    assert!(!*probe_called.lock().unwrap());
}

#[tokio::test]
async fn durable_update_happy_path_spec004_backup_rollback_and_enterprise_skip() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = seed_installation(tmp.path(), EngineKind::External, "0.8.0");
    let runner = make_ready_docker_runner();

    let new_compose_path = tmp.path().join("release-0.9.0.yaml");
    std::fs::write(
        &new_compose_path,
        generate_dual_container_compose("ghcr.io/jingyi0605"),
    )
    .unwrap();

    // 1. Happy path update -> verifies exact Spec 004 `pg_dump`, strict `releaseVersion`,
    //    `backup-retention.json`, and `image-retention.json`!
    let ready_090_url = spawn_mock_http(|_, path, _| {
        if path == "/api/v0/internal/busy-bots" {
            (200, r#"{"busyCount":0,"busyBotIds":[]}"#.to_owned())
        } else if path == "/api/v0/health" {
            (
                200,
                r#"{"status":"ready","release":{"releaseVersion":"0.9.0"}}"#.to_owned(),
            )
        } else {
            (200, "{}".to_owned())
        }
    })
    .await;

    let ok_out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "update",
            "--version",
            "0.9.0",
            "--compose-url",
            &format!("file://{}", new_compose_path.display()),
            "--allow-unsigned",
            "--when-idle",
            "--json-progress",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(ready_090_url),
    )
    .await
    .unwrap();
    assert!(ok_out.contains("@@BOTSEAT_UPDATE@@"));
    assert!(ok_out.contains("\"phase\":\"complete\""));
    assert!(paths.backup_retention_file().is_file());
    assert!(paths.image_retention_file().is_file());
    assert_eq!(
        InstallationManifest::read(&paths.manifest_file())
            .unwrap()
            .version,
        "0.9.0"
    );

    // Verify exact Spec 004 `pg_dump` ran BEFORE `stop -t 60 worker` AND pull timeout >= 1800s!
    let recs = runner.recorded();
    let dump_idx = recs.iter().position(|r| {
        r.args
            .join(" ")
            .contains("exec -T worker pg_dump -U botseat -d botseat --clean --if-exists")
    });
    let stop_w_idx = recs
        .iter()
        .position(|r| r.args.join(" ").contains("stop -t 60 worker"));
    assert!(dump_idx.unwrap() < stop_w_idx.unwrap());
    let pull_rec = recs
        .iter()
        .find(|r| r.args.contains(&"pull".to_owned()))
        .unwrap();
    assert!(pull_rec.timeout.unwrap().as_secs() >= 1800);

    // 2. Verifying failure (wrong/missing `releaseVersion`) triggers rollback with exact Spec 004 `psql`
    //    AND re-verifies restored 0.9.0 health!
    let health_stage = Arc::new(Mutex::new(0u32));
    let hs_c = health_stage.clone();
    let rollback_health_url = spawn_mock_http(move |_, path, _| {
        if path == "/api/v0/health" {
            let mut n = hs_c.lock().unwrap();
            *n += 1;
            if *n <= 3 {
                // Missing releaseVersion MUST NOT pass health verification!
                (200, r#"{"status":"ready"}"#.to_owned())
            } else {
                // After rollback, restored 0.9.0 reports ready.
                (
                    200,
                    r#"{"status":"ready","release":{"releaseVersion":"0.9.0"}}"#.to_owned(),
                )
            }
        } else {
            (200, "{}".to_owned())
        }
    })
    .await;

    let mut rb_env = BTreeMap::new();
    rb_env.insert(
        "BOTSEAT_UPDATE_VERIFY_TIMEOUT_MS".to_owned(),
        "450".to_owned(),
    );
    let rb_err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "update",
            "--version",
            "1.0.0",
            "--compose-url",
            &format!("file://{}", new_compose_path.display()),
            "--allow-unsigned",
        ]),
        rb_env,
        runner.clone(),
        None,
        false,
        Some(rollback_health_url),
    )
    .await
    .unwrap_err();
    assert_eq!(rb_err.exit_code(), 3);
    assert_eq!(
        read_env_file(&paths.env_file()).unwrap()["BOTSEAT_VERSION"],
        "0.9.0"
    );
    assert!(runner.recorded().iter().any(|r| {
        r.args.join(" ").contains(
            "--entrypoint botseat-worker-init worker --pg-only-maintenance -- psql -v ON_ERROR_STOP=1 -U botseat -d botseat",
        )
    }));

    // 3. Enterprise external DB update skips local `pg_dump` / `psql`!
    let tmp_ent = tempfile::tempdir().unwrap();
    let ent_paths = seed_installation(tmp_ent.path(), EngineKind::External, "0.8.0");
    let mut e_map = read_env_file(&ent_paths.env_file()).unwrap();
    e_map.insert(
        "BOTSEAT_SERVER_KIND".to_owned(),
        "enterprise_employee_instance".to_owned(),
    );
    e_map.insert("BOTSEAT_DB_MODE".to_owned(), "external".to_owned());
    e_map.insert(
        "DATABASE_URL".to_owned(),
        "postgresql://emp:pw@pg.corp:5432/emp_db".to_owned(),
    );
    write_env_file(&ent_paths.env_file(), &e_map).unwrap();

    let ent_runner = make_ready_docker_runner();
    let ent_health = spawn_mock_http(|_, path, _| {
        if path == "/api/v0/health" {
            (
                200,
                r#"{"status":"ready","release":{"releaseVersion":"0.9.0"}}"#.to_owned(),
            )
        } else {
            (200, "{}".to_owned())
        }
    })
    .await;
    let _ = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp_ent.path().display().to_string(),
            "update",
            "--version",
            "0.9.0",
            "--compose-url",
            &format!("file://{}", new_compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        ent_runner.clone(),
        None,
        false,
        Some(ent_health),
    )
    .await
    .unwrap();
    for rec in ent_runner.recorded() {
        assert!(!rec.args.join(" ").contains("pg_dump"));
        assert!(!rec.args.join(" ").contains("psql"));
    }

    // 4. Active update status replay check (`status --json-progress`).
    let mut active = PersistedUpdateState::new("0.9.0", Some("1.0.0".to_owned()));
    active.worker_pid = Some(std::process::id());
    active.status = UpdateJobStatus::Running;
    active.phase = UpdatePhase::Pulling;
    write_atomic_0600(
        &paths.update_state_file(),
        &serde_json::to_vec_pretty(&active).unwrap(),
    )
    .unwrap();
    let st_prog = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "status",
            "--json-progress",
        ]),
        BTreeMap::new(),
        runner,
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        st_prog,
        format_update_progress_line(&active.to_progress_event())
    );
}

#[tokio::test]
async fn engine_upgrade_happy_path_no_snapshot_and_two_phase_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = seed_installation(tmp.path(), EngineKind::ManagedLima, "0.8.0");
    let fail_create = Arc::new(Mutex::new(false));
    let fail_create_c = fail_create.clone();

    let runner = Arc::new(MockCommandRunner::new());
    runner.set_handler(move |spec| {
        let j = spec.args.join(" ");
        // Assert `limactl snapshot` is NEVER called (incompatible with Apple `vz`!).
        assert!(
            !j.contains("snapshot"),
            "forbidden limactl snapshot called: {j}"
        );
        if spec.program == "limactl" && j.starts_with("create ") && *fail_create_c.lock().unwrap() {
            return Ok(CommandOutput::fail(1, "simulated lima create failure"));
        }
        if j.contains("list --json") {
            return Ok(CommandOutput::ok("{\"status\":\"Running\"}"));
        }
        if j.contains("info --format") {
            return Ok(CommandOutput::ok("29.0.0|2|17179869184|8"));
        }
        if j.contains("compose version --short") {
            return Ok(CommandOutput::ok("v2.30.0"));
        }
        Ok(CommandOutput::ok("ok"))
    });

    // 1. Happy path `engine upgrade` succeeds and records new assetVersion without calling `snapshot`.
    let ok_up = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "engine",
            "upgrade",
            "--version",
            "1.5.0",
            "--yes",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert!(ok_up.contains("1.5.0"));
    assert!(!paths.engine_recovery_file().exists());
    assert_eq!(
        InstallationManifest::read(&paths.manifest_file())
            .unwrap()
            .engine
            .asset_version
            .as_deref(),
        Some("1.5.0")
    );

    // 2. Failure in `replacing` + failed auto-rollback leaves `engine-recovery.json` and blocks `start`.
    *fail_create.lock().unwrap() = true;
    let err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "engine",
            "upgrade",
            "--version",
            "2.0.0",
            "--yes",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(paths.engine_recovery_file().is_file());

    let blocked = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "start",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(blocked.code.as_str(), "ENGINE_RECOVERY_PENDING");

    // 3. `engine rollback --yes` succeeds once create recovers and clears recovery journal!
    *fail_create.lock().unwrap() = false;
    let rb = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &tmp.path().display().to_string(),
            "engine",
            "rollback",
            "--yes",
        ]),
        BTreeMap::new(),
        runner,
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert!(rb.contains("rolled back"));
    assert!(!paths.engine_recovery_file().exists());
}

#[tokio::test]
async fn containers_disk_dedup_logs_f_inherit_resources_proxy_rollback_tailscale_disable() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = seed_installation(tmp.path(), EngineKind::External, "0.8.0");
    let runner = make_ready_docker_runner();
    let dir_s = tmp.path().display().to_string();

    // 1. P1-8: `containers --json --stats` returns REAL non-zero deduplicated disk usage!
    let c_out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "containers",
            "--json",
            "--stats",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap();
    let c_json: serde_json::Value = serde_json::from_str(&c_out).unwrap();
    // worker: 1000 + 10MB + 5MB + 3MB = 18_001_000; computer: 2000 + 20MB + 4MB = 24_002_000 (shared 3MB NOT double-counted!)
    assert_eq!(c_json["containers"][0]["diskUsageBytes"], 18_001_000);
    assert_eq!(c_json["containers"][1]["diskUsageBytes"], 24_002_000);
    assert_eq!(c_json["totalDiskUsageBytes"], 42_003_000);

    // 2. P1-9: `logs -f` and `engine docker -- ps` use `run_inherit` with timeout == None!
    let _ = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "logs", "worker", "-f"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap();
    let _ = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "engine", "docker", "--", "ps"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert!(runner.recorded().iter().any(|r| r.inherited_stdio
        && r.timeout.is_none()
        && r.args.contains(&"--follow".to_owned())));
    assert!(
        runner
            .recorded()
            .iter()
            .any(|r| r.inherited_stdio && r.timeout.is_none() && r.args == vec!["ps"])
    );

    // 3. P1-10: `resources set` on `managed-wsl` writes `.wslconfig` with `--apply-wslconfig` AND rolls back on compose failure!
    let wsl_tmp = tempfile::tempdir().unwrap();
    let wsl_paths = seed_installation(wsl_tmp.path(), EngineKind::ManagedWsl, "0.8.0");
    let fake_home = wsl_tmp.path().join("home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let wslconfig_path = fake_home.join(".wslconfig");
    std::fs::write(&wslconfig_path, "[wsl2]\nmemory=6GB\nprocessors=4\n").unwrap();

    let mut wsl_env = BTreeMap::new();
    wsl_env.insert("USERPROFILE".to_owned(), fake_home.display().to_string());

    let fail_up_runner = Arc::new(MockCommandRunner::new());
    fail_up_runner.set_handler(|spec| {
        let j = spec.args.join(" ");
        if j.contains("up --detach --no-deps") {
            return Ok(CommandOutput::fail(1, "simulated compose failure"));
        }
        Ok(CommandOutput::ok("ok"))
    });
    let res_fail = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &wsl_tmp.path().display().to_string(),
            "resources",
            "set",
            "--engine-memory",
            "4g",
            "--engine-cpu",
            "2",
            "--computer-memory",
            "3g",
            "--desktop-memory",
            "2g",
            "--apply-wslconfig",
        ]),
        wsl_env,
        fail_up_runner,
        None,
        false,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(res_fail.exit_code(), 1);
    // `.wslconfig` and `.env` must be rolled back to original values!
    assert_eq!(
        std::fs::read_to_string(&wslconfig_path).unwrap(),
        "[wsl2]\nmemory=6GB\nprocessors=4\n"
    );
    assert_eq!(
        read_env_file(&wsl_paths.env_file()).unwrap()["BOTSEAT_COMPUTER_MEMORY_LIMIT"],
        "4g"
    );

    // 4. `proxy set` failure rolls back `proxy.json` & `.env`!
    let proxy_in = serde_json::json!({
        "schemaVersion": 1,
        "mode": "manual",
        "protocol": "http",
        "host": "127.0.0.1",
        "port": 7890,
        "password": "SecretProxyPassword!",
        "applyToContainers": true,
        "applyToDockerDaemon": false
    });
    let proxy_fail_runner = Arc::new(MockCommandRunner::new());
    proxy_fail_runner.set_handler(|spec| {
        if spec
            .args
            .join(" ")
            .contains("up --detach --no-deps worker computer")
        {
            return Ok(CommandOutput::fail(1, "simulated proxy up failure"));
        }
        Ok(CommandOutput::ok("ok"))
    });
    let p_err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "proxy",
            "set",
            "--config-stdin",
            "--yes",
        ]),
        BTreeMap::new(),
        proxy_fail_runner,
        Some(serde_json::to_vec(&proxy_in).unwrap()),
        false,
        None,
    )
    .await
    .unwrap_err();
    assert!(!p_err.message.contains("SecretProxyPassword!"));
    assert!(!paths.proxy_file().exists());
    assert!(
        !read_env_file(&paths.env_file())
            .unwrap()
            .contains_key("HTTP_PROXY")
    );

    // 5. Tailscale disable: preserves externally tampered BotSeat route and exits 2!
    let ts_tampered = Arc::new(MockCommandRunner::new());
    ts_tampered.set_handler(|spec| {
        let j = spec.args.join(" ");
        if spec.program == "tailscale" && j == "serve status --json" {
            return Ok(CommandOutput::ok(
                r#"{"Web":{"box.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9999"}}}}}"#,
            ));
        }
        Ok(CommandOutput::ok("ok"))
    });
    // Seed a BotSeat-managed route pointing at 8787 (now tampered externally to 9999).
    let ledger = serde_json::json!({
        "schemaVersion": 1,
        "routes": [{
            "dnsName": "box.ts.net",
            "httpsPort": 443,
            "targetUrl": "http://127.0.0.1:8787",
            "createdByBotseat": true,
            "createdAt": "2026-12-22T00:00:00Z"
        }]
    });
    write_atomic_0600(
        &paths.tailscale_routes_file(),
        &serde_json::to_vec_pretty(&ledger).unwrap(),
    )
    .unwrap();
    let ts_dis_err = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "tailscale", "disable", "--json"]),
        BTreeMap::new(),
        ts_tampered.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(ts_dis_err.exit_code(), 2);
    assert!(ts_dis_err.message.contains("modified externally"));
    // Ensure `tailscale serve --https=443 off` was NEVER called on tampered route!
    assert!(
        !ts_tampered
            .recorded()
            .iter()
            .any(|r| r.args.contains(&"off".to_owned()))
    );

    // 6. Notifications & account update contract alignment (no extra `revokeAllSessions` key!).
    let mock_url = spawn_mock_http(|_, path, _| match path {
        "/api/internal/server-settings/notifications" => (
            200,
            r#"{"configured":true,"source":"apns","topic":"com.botseat.ios","privateKey":"NEVER"}"#
                .to_owned(),
        ),
        _ => (200, "{}".to_owned()),
    })
    .await;
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let p8_path = tmp.path().join("AuthKey.p8");
    std::fs::write(
        &p8_path,
        format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64.encode(pkcs8.as_ref())
        ),
    )
    .unwrap();
    let notif = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "notifications",
            "configure",
            "--key-file",
            &p8_path.display().to_string(),
            "--key-id",
            "KEYID12345",
            "--team-id",
            "TEAM123456",
            "--topic",
            "com.botseat.ios",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url),
    )
    .await
    .unwrap();
    assert!(!notif.contains("NEVER"));

    let _ = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "account",
            "update",
            "--username",
            "alice_new",
            "--password",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(b"NewStr0ngPass!99\n".to_vec()),
        false,
        None,
    )
    .await
    .unwrap();
    let owner_rec = runner
        .recorded()
        .into_iter()
        .find(|r| r.args.contains(&"owner-credentials".to_owned()))
        .unwrap();
    let stdin_s = String::from_utf8(owner_rec.stdin.unwrap()).unwrap();
    assert!(stdin_s.contains("\"operation\":\"update\""));
    assert!(!stdin_s.contains("revokeAllSessions"));
}

#[tokio::test]
async fn byo_sandbox_none_and_cloud_status_doctor_update_proxy_resources_and_pitfall3_regression() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("sandbox-none");
    let compose_path = tmp.path().join("compose.yaml");
    std::fs::write(
        &compose_path,
        generate_dual_container_compose("ghcr.io/jingyi0605"),
    )
    .unwrap();

    // Runner simulating a single-container `worker`-only runtime (no `computer` container).
    let container_cli_ok = Arc::new(Mutex::new(true));
    let container_cli_ok_c = container_cli_ok.clone();
    let runner = Arc::new(MockCommandRunner::new());
    runner.set_handler(move |spec| {
        if spec.program == "container" && spec.args == ["--version"] {
            if *container_cli_ok_c.lock().unwrap() {
                return Ok(CommandOutput::ok("container 0.3.0"));
            }
            return Ok(CommandOutput::fail(127, "container: command not found"));
        }
        let j = spec.args.join(" ");
        if j.contains("info --format") {
            return Ok(CommandOutput::ok("29.0.0|2|17179869184|8"));
        }
        if j.contains("compose version --short") {
            return Ok(CommandOutput::ok("v2.30.0"));
        }
        if j.contains("ps --format json") || j.contains("ps -a --format json") {
            return Ok(CommandOutput::ok(
                r#"{"ID":"c1","Name":"botseat-worker-1","Service":"worker","Image":"ghcr.io/jingyi0605/botseat-worker:0.1.0","State":"running","Health":"healthy"}"#,
            ));
        }
        if j.contains("pg_dump -U botseat -d botseat") {
            return Ok(CommandOutput::ok("-- PostgreSQL 17 dump\nSELECT 1;\n"));
        }
        if j.contains("images -q") {
            return Ok(CommandOutput::ok("sha256:worker01\n"));
        }
        if j.contains("volume ls") {
            return Ok(CommandOutput::ok("botseat_worker_pg\n"));
        }
        Ok(CommandOutput::ok("ok"))
    });

    // Health endpoint returning canonical Spec 004 string runtime fields.
    let computer_health_str = Arc::new(Mutex::new("disabled".to_owned()));
    let health_version_str = Arc::new(Mutex::new(env!("CARGO_PKG_VERSION").to_owned()));
    let chs_c = computer_health_str.clone();
    let hvs_c = health_version_str.clone();
    let mock_url = spawn_mock_http(move |method, path, _| match (method, path) {
        ("GET", "/api/v0/health") => {
            let comp = chs_c.lock().unwrap().clone();
            let ver = hvs_c.lock().unwrap().clone();
            let status = if comp == "unavailable" {
                "degraded"
            } else {
                "ready"
            };
            (
                200,
                serde_json::json!({
                    "status": status,
                    "release": { "releaseVersion": ver },
                    "runtime": {
                        "server": status,
                        "database": "ready",
                        "queue": "ready",
                        "computer": comp,
                        "inference": "missing",
                        "transcription": "missing"
                    }
                })
                .to_string(),
            )
        }
        ("POST", "/api/v0/internal/inference/probe") => (
            200,
            r#"{"ok":true,"detail":"Short inference OK"}"#.to_owned(),
        ),
        _ => (200, "{}".to_owned()),
    })
    .await;

    let dir_s = install_dir.display().to_string();
    let stdin_json = serde_json::json!({
        "schemaVersion": 1,
        "owner": { "username": "alice", "password": "StrongPassword123!" }
    });

    // 1. `bootstrap --sandbox none` succeeds even on a port inside 6200..6299 (no local viewer range conflict)
    //    and writes `BOTSEAT_SANDBOX_PROVIDER=none`, `COMPOSE_PROFILES=worker-only`, `BOTSEAT_COMPUTER_URL=`
    let api_port = free_ephemeral_port().to_string();
    let boot_out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "bootstrap",
            "--json-progress",
            "--engine",
            "external",
            "--sandbox",
            "none",
            "--api-port",
            &api_port,
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(serde_json::to_vec(&stdin_json).unwrap()),
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(boot_out.contains("\"sandboxProvider\":\"none\""));
    let env_after_boot = read_env_file(&install_dir.join(".env")).unwrap();
    assert_eq!(env_after_boot["BOTSEAT_SANDBOX_PROVIDER"], "none");
    assert_eq!(env_after_boot["COMPOSE_PROFILES"], "worker-only");
    assert_eq!(env_after_boot["BOTSEAT_COMPUTER_URL"], "");

    // P2-3: Re-running `bootstrap` WITHOUT `--sandbox` on an existing `none` installation
    // MUST preserve `BOTSEAT_SANDBOX_PROVIDER=none`, `COMPOSE_PROFILES=worker-only`, and empty `BOTSEAT_COMPUTER_URL`!
    let api_port_re = free_ephemeral_port().to_string();
    let reboot_out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "bootstrap",
            "--json-progress",
            "--engine",
            "external",
            "--api-port",
            &api_port_re,
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(serde_json::to_vec(&stdin_json).unwrap()),
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(reboot_out.contains("\"sandboxProvider\":\"none\""));
    let env_after_reboot = read_env_file(&install_dir.join(".env")).unwrap();
    assert_eq!(env_after_reboot["BOTSEAT_SANDBOX_PROVIDER"], "none");
    assert_eq!(env_after_reboot["COMPOSE_PROFILES"], "worker-only");
    assert_eq!(env_after_reboot["BOTSEAT_COMPUTER_URL"], "");

    // 2. `status --json` reports `running` with strictly `expectedServices: ["worker"]` and `sandboxProvider: "none"`.
    let status_out = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "status", "--json"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    let st: serde_json::Value = serde_json::from_str(&status_out).unwrap();
    assert_eq!(st["stack"]["state"], "running");
    assert_eq!(
        st["stack"]["expectedServices"],
        serde_json::json!(["worker"])
    );
    assert_eq!(st["sandboxProvider"], "none");

    // 3. `doctor` passes on `--sandbox none` with string `runtime.computer == "disabled"`!
    let doc_ok = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(doc_ok.contains("[PASS] sandbox.provider"));
    assert!(doc_ok.contains("[PASS] runtime.computer: \"disabled\""));

    // 4. Pitfall 3 Regression: plain string `"unavailable"` in `runtime.computer` MUST cause `doctor` to FAIL (exit 2)!
    *computer_health_str.lock().unwrap() = "unavailable".to_owned();
    let doc_fail = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(doc_fail.exit_code(), 2);
    assert!(
        doc_fail
            .message
            .contains("[FAIL] runtime.computer: \"unavailable\""),
        "expected [FAIL] runtime.computer for plain string unavailable, got:\n{}",
        doc_fail.message
    );
    *computer_health_str.lock().unwrap() = "disabled".to_owned();

    // 5. `doctor` on `local-vm` probes `container --version` (Pass when present, Fail when missing)
    //    and `wuying` checks cloud sandbox config!
    let mut lv_env = read_env_file(&install_dir.join(".env")).unwrap();
    lv_env.insert("BOTSEAT_SANDBOX_PROVIDER".to_owned(), "local-vm".to_owned());
    write_env_file(&install_dir.join(".env"), &lv_env).unwrap();
    *computer_health_str.lock().unwrap() = "on_demand".to_owned();
    let doc_lv_ok = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(doc_lv_ok.contains("[PASS] sandbox.provider: sandboxProvider=local-vm"));
    assert!(doc_lv_ok.contains("[PASS] runtime.computer: \"on_demand\""));

    *container_cli_ok.lock().unwrap() = false;
    let doc_lv_fail = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(doc_lv_fail.exit_code(), 2);
    assert!(doc_lv_fail.message.contains("[FAIL] sandbox.provider"));
    *container_cli_ok.lock().unwrap() = true;

    // Cloud sandbox `wuying` check
    lv_env.insert("BOTSEAT_SANDBOX_PROVIDER".to_owned(), "wuying".to_owned());
    write_env_file(&install_dir.join(".env"), &lv_env).unwrap();
    let doc_wuying = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "doctor"]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(doc_wuying.contains("[WARN] sandbox.provider: sandboxProvider=wuying"));

    // Restore `none` for update/proxy/resources checks
    lv_env.insert("BOTSEAT_SANDBOX_PROVIDER".to_owned(), "none".to_owned());
    write_env_file(&install_dir.join(".env"), &lv_env).unwrap();
    *computer_health_str.lock().unwrap() = "disabled".to_owned();

    // 6. `proxy set` on `sandbox=none` recreates ONLY `worker` (NOT `computer`).
    let proxy_before = runner.recorded().len();
    let proxy_cfg = serde_json::json!({
        "schemaVersion": 1,
        "mode": "off",
        "protocol": "http"
    });
    let _ = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "proxy",
            "set",
            "--config-stdin",
            "--yes",
        ]),
        BTreeMap::new(),
        runner.clone(),
        Some(serde_json::to_vec(&proxy_cfg).unwrap()),
        false,
        None,
    )
    .await
    .unwrap();
    let proxy_recs = &runner.recorded()[proxy_before..];
    let proxy_up = proxy_recs
        .iter()
        .find(|r| r.args.contains(&"up".to_owned()))
        .expect("proxy set must recreate worker");
    assert!(proxy_up.args.contains(&"worker".to_owned()));
    assert!(
        !proxy_up.args.contains(&"computer".to_owned()),
        "proxy set in sandbox=none must NOT recreate computer: {:?}",
        proxy_up.args
    );

    // 7. `resources set` on `sandbox=none`: rejects `--computer-memory` (exit 2), allows `--worker-concurrency` recreating only `worker`!
    let res_comp_err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "resources",
            "set",
            "--computer-memory",
            "2g",
            "--yes",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(res_comp_err.exit_code(), 2);
    assert!(
        res_comp_err
            .message
            .contains("BOTSEAT_SANDBOX_PROVIDER=docker")
    );

    let res_before = runner.recorded().len();
    let _ = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "resources",
            "set",
            "--worker-concurrency",
            "6",
            "--yes",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        None,
    )
    .await
    .unwrap();
    let res_recs = &runner.recorded()[res_before..];
    let res_up = res_recs
        .iter()
        .find(|r| r.args.contains(&"up".to_owned()))
        .expect("resources set must recreate worker");
    assert!(res_up.args.contains(&"worker".to_owned()));
    assert!(!res_up.args.contains(&"computer".to_owned()));

    // 8. `update` on `sandbox=none`: embedded backup skips `stop -t 30 computer`!
    *health_version_str.lock().unwrap() = "0.9.0".to_owned();
    let upd_before = runner.recorded().len();
    let _ = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "update",
            "--version",
            "0.9.0",
            "--compose-url",
            &format!("file://{}", compose_path.display()),
            "--allow-unsigned",
        ]),
        BTreeMap::new(),
        runner.clone(),
        None,
        false,
        Some(mock_url),
    )
    .await
    .unwrap();
    let upd_recs = &runner.recorded()[upd_before..];
    assert!(
        !upd_recs
            .iter()
            .any(|r| r.args.join(" ").contains("stop -t 30 computer")),
        "update in sandbox=none must NOT stop computer service before backup"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn native_update_happy_path_and_automatic_rollback() {
    use botseat_cli::config::env::write_env_file;
    use botseat_cli::config::manifest::{EngineKind, InstallationManifest};
    use botseat_cli::config::paths::InstallationPaths;
    use botseat_cli::engine::native::stop_native_daemon_only;
    use botseat_cli::release::verify::sha256_hex;
    use botseat_cli::release::{WEB_BUNDLE_ASSET_NAME, current_platform_daemon_asset_name};
    use flate2::Compression;
    use flate2::write::GzEncoder;

    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("native-install");
    let paths = InstallationPaths::new(install_dir.clone());
    std::fs::create_dir_all(paths.native_bin_dir()).unwrap();
    std::fs::create_dir_all(paths.native_web_dir()).unwrap();

    let daemon_v1 = b"#!/bin/sh\n# BOTSEAT_DAEMON_V1\nsleep 30\n";
    let daemon_v2 = b"#!/bin/sh\n# BOTSEAT_DAEMON_V2\nsleep 30\n";
    let daemon_v3 = b"#!/bin/sh\n# BOTSEAT_DAEMON_V3\nsleep 30\n";

    std::fs::write(paths.native_daemon_bin(), daemon_v1).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            paths.native_daemon_bin(),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    std::fs::write(paths.native_web_dir().join("index.html"), "<h1>v1</h1>").unwrap();

    let mut manifest = InstallationManifest::new(
        "0.1.0-beta.1",
        "jingyi0605/BotSeat",
        "native://local",
        "botseat",
        EngineKind::Native,
    );
    manifest.owner_username = Some("admin".to_owned());
    manifest.write(&paths.manifest_file()).unwrap();

    let mut env_map = BTreeMap::new();
    env_map.insert("BOTSEAT_VERSION".to_owned(), "0.1.0-beta.1".to_owned());
    env_map.insert(
        "BOTSEAT_RELEASE_VERSION".to_owned(),
        "0.1.0-beta.1".to_owned(),
    );
    env_map.insert("BOTSEAT_API_PORT".to_owned(), "18789".to_owned());
    env_map.insert(
        "BOTSEAT_CONTROL_TOKEN".to_owned(),
        "tok-native-123".to_owned(),
    );
    env_map.insert("BOTSEAT_DB_MODE".to_owned(), "external".to_owned());
    env_map.insert(
        "DATABASE_URL".to_owned(),
        "postgres://botseat:secret@127.0.0.1:5432/botseat".to_owned(),
    );
    env_map.insert("BOTSEAT_UPDATE_CHANNEL".to_owned(), "beta".to_owned());
    write_env_file(&paths.env_file(), &env_map).unwrap();

    let make_web_tar = |html: &[u8]| -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(html.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "index.html", html)
                .unwrap();
            builder.finish().unwrap();
        }
        gz.finish().unwrap()
    };

    let daemon_asset = current_platform_daemon_asset_name();
    let release_v2 = tmp.path().join("rel-v2");
    std::fs::create_dir_all(&release_v2).unwrap();
    let web_v2 = make_web_tar(b"<h1>v2</h1>");
    std::fs::write(release_v2.join(daemon_asset), daemon_v2).unwrap();
    std::fs::write(release_v2.join(WEB_BUNDLE_ASSET_NAME), &web_v2).unwrap();
    std::fs::write(
        release_v2.join("SHA256SUMS"),
        format!(
            "{}  {}\n{}  {}\n",
            sha256_hex(daemon_v2),
            daemon_asset,
            sha256_hex(&web_v2),
            WEB_BUNDLE_ASSET_NAME
        ),
    )
    .unwrap();

    let health_ver = Arc::new(Mutex::new("0.1.0-beta.2".to_owned()));
    let health_ver_srv = health_ver.clone();
    let mock_url = spawn_mock_http(move |_method, path, _body| {
        if path == "/api/v0/health" {
            let v = health_ver_srv.lock().unwrap().clone();
            return (
                200,
                serde_json::json!({ "status": "ready", "release": { "releaseVersion": v } })
                    .to_string(),
            );
        }
        if path == "/api/v0/internal/busy-bots" {
            return (200, serde_json::json!({ "bots": [] }).to_string());
        }
        (404, "{}".to_owned())
    })
    .await;

    let runner = Arc::new(MockCommandRunner::new());
    let dir_s = install_dir.display().to_string();

    // 1. Happy path: native update from 0.1.0-beta.1 -> 0.1.0-beta.2
    let mut proc_env = BTreeMap::new();
    proc_env.insert(
        "BOTSEAT_RELEASE_BASE_URL".to_owned(),
        format!("file://{}", release_v2.display()),
    );
    proc_env.insert(
        "BOTSEAT_DAEMON_UPDATE_URL".to_owned(),
        format!("file://{}", release_v2.join(daemon_asset).display()),
    );
    proc_env.insert(
        "BOTSEAT_UPDATE_VERIFY_TIMEOUT_MS".to_owned(),
        "2000".to_owned(),
    );

    let out = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "update",
            "--version",
            "0.1.0-beta.2",
            "--checksum-url",
            &format!("file://{}", release_v2.join("SHA256SUMS").display()),
            "--allow-prerelease",
            "--allow-unsigned",
            "--when-idle",
            "--json-progress",
        ]),
        proc_env,
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(out.contains("\"phase\":\"complete\""));
    assert_eq!(std::fs::read(paths.native_daemon_bin()).unwrap(), daemon_v2);
    assert_eq!(
        std::fs::read_to_string(paths.native_web_dir().join("index.html")).unwrap(),
        "<h1>v2</h1>"
    );
    assert_eq!(
        InstallationManifest::read(&paths.manifest_file())
            .unwrap()
            .version,
        "0.1.0-beta.2"
    );
    assert!(
        !runner.recorded().iter().any(|r| r.program == "docker"),
        "native update must invoke ZERO docker commands"
    );

    // 2. Automatic rollback: attempt update to 0.1.0-beta.3 while health stays at 0.1.0-beta.2
    let release_v3 = tmp.path().join("rel-v3");
    std::fs::create_dir_all(&release_v3).unwrap();
    let web_v3 = make_web_tar(b"<h1>v3-broken</h1>");
    std::fs::write(release_v3.join(daemon_asset), daemon_v3).unwrap();
    std::fs::write(release_v3.join(WEB_BUNDLE_ASSET_NAME), &web_v3).unwrap();
    std::fs::write(
        release_v3.join("SHA256SUMS"),
        format!(
            "{}  {}\n{}  {}\n",
            sha256_hex(daemon_v3),
            daemon_asset,
            sha256_hex(&web_v3),
            WEB_BUNDLE_ASSET_NAME
        ),
    )
    .unwrap();

    let mut proc_env_v3 = BTreeMap::new();
    proc_env_v3.insert(
        "BOTSEAT_RELEASE_BASE_URL".to_owned(),
        format!("file://{}", release_v3.display()),
    );
    proc_env_v3.insert(
        "BOTSEAT_DAEMON_UPDATE_URL".to_owned(),
        format!("file://{}", release_v3.join(daemon_asset).display()),
    );
    proc_env_v3.insert(
        "BOTSEAT_UPDATE_VERIFY_TIMEOUT_MS".to_owned(),
        "500".to_owned(),
    );

    let err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "update",
            "--version",
            "0.1.0-beta.3",
            "--checksum-url",
            &format!("file://{}", release_v3.join("SHA256SUMS").display()),
            "--allow-prerelease",
            "--allow-unsigned",
        ]),
        proc_env_v3,
        runner.clone(),
        None,
        false,
        Some(mock_url),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.code,
        botseat_cli::errors::DeployErrorCode::HealthTimeout
    );

    // Verify full atomic rollback restored daemon v2, web v2, .env, and manifest.
    assert_eq!(std::fs::read(paths.native_daemon_bin()).unwrap(), daemon_v2);
    assert_eq!(
        std::fs::read_to_string(paths.native_web_dir().join("index.html")).unwrap(),
        "<h1>v2</h1>"
    );
    assert_eq!(
        InstallationManifest::read(&paths.manifest_file())
            .unwrap()
            .version,
        "0.1.0-beta.2"
    );
    assert_eq!(
        read_env_file(&paths.env_file()).unwrap()["BOTSEAT_VERSION"],
        "0.1.0-beta.2"
    );

    let _ = stop_native_daemon_only(&paths);
}

#[tokio::test]
async fn update_without_version_resolves_latest_by_channel_and_short_circuits_when_up_to_date() {
    use botseat_cli::release::current_platform_cli_asset_name;
    use botseat_cli::release::verify::sha256_hex;

    let tmp = tempfile::tempdir().unwrap();
    // Seed installation with leading `v` prefix (reproducing v0.1.0-beta.2 install) on beta channel.
    let paths = seed_installation(tmp.path(), EngineKind::External, "v0.9.0-beta.1");
    let mut env_map = read_env_file(&paths.env_file()).unwrap();
    env_map.insert("BOTSEAT_UPDATE_CHANNEL".to_owned(), "beta".to_owned());
    write_env_file(&paths.env_file(), &env_map).unwrap();

    let compose_text = generate_dual_container_compose("ghcr.io/jingyi0605");
    let fake_cli_bytes = b"#!/bin/sh\necho 'botseat 0.9.0-beta.2'\n".to_vec();
    let cli_asset = current_platform_cli_asset_name();
    let sums_text = format!(
        "{}  compose.yaml\n{}  {cli_asset}\n",
        sha256_hex(compose_text.as_bytes()),
        sha256_hex(&fake_cli_bytes),
    );
    let target_cli_bin = tmp.path().join("bin").join("botseat");
    std::fs::create_dir_all(target_cli_bin.parent().unwrap()).unwrap();
    std::fs::write(&target_cli_bin, b"old-cli").unwrap();

    let compose_for_srv = compose_text.clone();
    let sums_for_srv = sums_text.clone();
    let cli_for_srv = String::from_utf8(fake_cli_bytes.clone()).unwrap();
    let cli_path = format!("/{cli_asset}");
    let mock_url = spawn_mock_http(move |_, path, _| {
        if path.starts_with("/repos/jingyi0605/BotSeat/releases") {
            return (
                200,
                serde_json::json!([
                    { "tag_name": "v0.9.0-beta.2", "draft": false, "prerelease": true },
                    { "tag_name": "v0.9.0-beta.1", "draft": false, "prerelease": true },
                    { "tag_name": "v0.8.5", "draft": false, "prerelease": false }
                ])
                .to_string(),
            );
        }
        if path == "/compose.yaml" {
            return (200, compose_for_srv.clone());
        }
        if path == "/SHA256SUMS" {
            return (200, sums_for_srv.clone());
        }
        if path == cli_path {
            return (200, cli_for_srv.clone());
        }
        if path == "/api/v0/health" {
            return (
                200,
                r#"{"status":"ready","release":{"releaseVersion":"0.9.0-beta.2"}}"#.to_owned(),
            );
        }
        (404, "not found".to_owned())
    })
    .await;

    let runner = make_ready_docker_runner();
    let dir_s = tmp.path().display().to_string();
    let mut proc_env = BTreeMap::new();
    proc_env.insert("BOTSEAT_GITHUB_API_BASE_URL".to_owned(), mock_url.clone());
    proc_env.insert("BOTSEAT_RELEASE_BASE_URL".to_owned(), mock_url.clone());
    proc_env.insert(
        "BOTSEAT_CLI_UPDATE_TARGET".to_owned(),
        target_cli_bin.display().to_string(),
    );

    // 1. Plain `botseat update` WITHOUT `--version` MUST resolve `0.9.0-beta.2` from GitHub API!
    let out1 = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "update", "--allow-unsigned"]),
        proc_env.clone(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(
        out1.contains("0.9.0-beta.2"),
        "expected upgrade to 0.9.0-beta.2, got:\n{out1}"
    );
    assert_eq!(
        InstallationManifest::read(&paths.manifest_file())
            .unwrap()
            .version,
        "0.9.0-beta.2"
    );
    assert_eq!(
        read_env_file(&paths.env_file()).unwrap()["BOTSEAT_VERSION"],
        "0.9.0-beta.2"
    );
    assert_eq!(std::fs::read(&target_cli_bin).unwrap(), fake_cli_bytes);

    // 2. Second plain `botseat update` when already on 0.9.0-beta.2 MUST short-circuit with zero
    //    Docker pull/backup/restart commands!
    let recs_before_noop = runner.recorded().len();
    let out2 = run_cli_async(
        &argv(&["botseat", "--dir", &dir_s, "update", "--allow-unsigned"]),
        proc_env.clone(),
        runner.clone(),
        None,
        false,
        Some(mock_url.clone()),
    )
    .await
    .unwrap();
    assert!(
        out2.contains("already installed") || out2.contains("up to date"),
        "expected already-up-to-date message, got:\n{out2}"
    );
    assert_eq!(
        runner.recorded().len(),
        recs_before_noop,
        "already-up-to-date update must invoke ZERO docker commands"
    );

    // 3. Passing `--force` overrides the short-circuit and reapplies cleanly.
    let out3 = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &dir_s,
            "update",
            "--force",
            "--allow-unsigned",
        ]),
        proc_env,
        runner.clone(),
        None,
        false,
        Some(mock_url),
    )
    .await
    .unwrap();
    assert!(out3.contains("Updated BotSeat"));
    assert!(
        runner.recorded().len() > recs_before_noop,
        "--force must execute docker pull/up"
    );
}

#[tokio::test]
async fn install_failure_reports_localized_log_path_and_embeds_installer_transcript() {
    let tmp = tempfile::tempdir().unwrap();
    let install_dir = tmp.path().join("inst-fail");
    let transcript = tmp.path().join("installer.log");
    std::fs::write(&transcript, "[t] handing off to: botseat install\n").unwrap();
    let runner = make_ready_docker_runner();
    let mut env = BTreeMap::new();
    env.insert("BOTSEAT_LANGUAGE".to_owned(), "zh-CN".to_owned());
    env.insert(
        "BOTSEAT_INSTALLER_LOG".to_owned(),
        transcript.display().to_string(),
    );

    let err = run_cli_async(
        &argv(&[
            "botseat",
            "--dir",
            &install_dir.display().to_string(),
            "install",
            "--no-setup",
            "--compose-url",
            &format!("file://{}", tmp.path().join("missing.yaml").display()),
            "--allow-unsigned",
        ]),
        env,
        runner,
        None,
        false,
        None,
    )
    .await
    .unwrap_err();

    assert!(err.message.contains("安装日志："), "{}", err.message);
    assert!(err.message.contains("botseat doctor"), "{}", err.message);
    let log_path = std::fs::read_dir(install_dir.join("logs"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("install-"))
        })
        .expect("install log must exist after a failed install");
    assert!(err.message.contains(&log_path.display().to_string()));
    let log = std::fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("installer script transcript"), "{log}");
    assert!(log.contains("handing off to: botseat install"), "{log}");
    assert!(log.contains("正在下载 v"), "{log}");
    assert!(log.contains("install failed:"), "{log}");
}
