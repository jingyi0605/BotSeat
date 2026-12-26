//! Real Docker & Docker Compose dual-container black-box E2E tests (ZERO skip env shortcuts!).
//!
//! Validates:
//! 1. Generated dual-container `compose.yaml` + `compose.local.yaml` against REAL `docker compose config`
//!    for Personal embedded mode, Enterprise external DB mode, and optional `https`/`voice-local` profiles.
//! 2. Real lightweight dual-container (`worker` + `computer`) stack lifecycle via the real `botseat` binary,
//!    with a REAL HTTP `/api/v0/health` responder running inside the `worker` container on `BOTSEAT_API_PORT`:
//!    `start` -> `status` (exit 0!) -> `status --json` (`running`, `healthReady: true`) ->
//!    `containers --json --stats` (non-zero disk usage) -> `logs worker --json` (redaction check) ->
//!    `restart computer` -> `stop` -> `uninstall --yes --purge` (guaranteed zero leftover containers/volumes).

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;

use botseat_cli::compose::{generate_compose_local_yaml, generate_dual_container_compose};
use botseat_cli::config::atomic::write_atomic_0600;
use botseat_cli::config::env::{
    SandboxProviderKind, default_personal_env, generate_initial_env, write_env_file,
};
use botseat_cli::config::manifest::{EngineKind, InstallationManifest};
use botseat_cli::config::paths::InstallationPaths;

fn botseat_bin() -> &'static str {
    env!("CARGO_BIN_EXE_botseat")
}

fn docker_is_ready() -> bool {
    Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn find_local_alpine_image() -> Option<String> {
    let out = Command::new("docker")
        .args(["images", "--format", "{{.Repository}}:{{.Tag}}"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for candidate in [
        "alpine:3",
        "alpine:latest",
        "postgres:17-alpine",
        "postgres:16-alpine",
    ] {
        if text.lines().any(|l| l.trim() == candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

/// RAII guard guaranteeing zero leftover Docker containers or volumes even if an assertion panics.
struct ComposeCleanupGuard {
    project: String,
    compose_file: PathBuf,
    env_file: PathBuf,
}

impl Drop for ComposeCleanupGuard {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args([
                "compose",
                "--project-name",
                &self.project,
                "--env-file",
                &self.env_file.display().to_string(),
                "-f",
                &self.compose_file.display().to_string(),
                "down",
                "--volumes",
                "--remove-orphans",
            ])
            .output();
    }
}

#[test]
fn docker_compose_config_validates_personal_enterprise_and_profiles() {
    if !docker_is_ready() {
        eprintln!("Skipping Docker E2E test: Docker daemon unavailable");
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let paths = InstallationPaths::new(tmp.path().to_path_buf());
    let compose = generate_dual_container_compose("ghcr.io/jingyi0605");
    write_atomic_0600(&paths.compose_file(), compose.as_bytes()).unwrap();
    let local_yaml = generate_compose_local_yaml("4g", Some(2.0));
    write_atomic_0600(&paths.compose_local_file(), local_yaml.as_bytes()).unwrap();

    // 1. Personal mode (default `COMPOSE_PROFILES=direct`) -> strictly 2 services: `worker` + `computer`.
    let personal_env = default_personal_env(
        "0.1.0",
        18787,
        4 * 1024 * 1024 * 1024,
        2 * 1024 * 1024 * 1024,
        4,
    );
    write_env_file(&paths.env_file(), &personal_env).unwrap();

    let cfg_personal = Command::new("docker")
        .args([
            "compose",
            "--env-file",
            &paths.env_file().display().to_string(),
            "-f",
            &paths.compose_file().display().to_string(),
            "-f",
            &paths.compose_local_file().display().to_string(),
            "config",
            "--services",
        ])
        .output()
        .unwrap();
    assert!(
        cfg_personal.status.success(),
        "personal docker compose config failed: {}",
        String::from_utf8_lossy(&cfg_personal.stderr)
    );
    let mut svcs: Vec<String> = String::from_utf8_lossy(&cfg_personal.stdout)
        .lines()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    svcs.sort();
    assert_eq!(svcs, vec!["computer", "worker"]);

    let rendered = Command::new("docker")
        .args([
            "compose",
            "--env-file",
            &paths.env_file().display().to_string(),
            "-f",
            &paths.compose_file().display().to_string(),
            "-f",
            &paths.compose_local_file().display().to_string(),
            "config",
        ])
        .output()
        .unwrap();
    assert!(rendered.status.success());
    let rendered_yaml = String::from_utf8_lossy(&rendered.stdout);
    assert!(
        rendered_yaml.contains("stop_grace_period: 1m0s")
            || rendered_yaml.contains("stop_grace_period: 60s")
    );
    assert!(rendered_yaml.contains("stop_grace_period: 30s"));
    assert!(rendered_yaml.contains("mem_limit:"));
    assert!(rendered_yaml.contains("memswap_limit:"));
    assert!(rendered_yaml.contains("botseat_worker_pg"));
    assert!(!rendered_yaml.contains("botseat_postgres"));

    // 2. Enterprise mode (`BOTSEAT_SERVER_KIND=enterprise_employee_instance`, `BOTSEAT_DB_MODE=external`)
    let mut ent_env = personal_env.clone();
    ent_env.insert(
        "BOTSEAT_SERVER_KIND".to_owned(),
        "enterprise_employee_instance".to_owned(),
    );
    ent_env.insert("BOTSEAT_DB_MODE".to_owned(), "external".to_owned());
    ent_env.insert(
        "DATABASE_URL".to_owned(),
        "postgresql://emp:pw@db.corp.internal:5432/emp_db".to_owned(),
    );
    ent_env.insert(
        "BOTSEAT_HUB_URL".to_owned(),
        "https://hub.corp.internal".to_owned(),
    );
    write_env_file(&paths.env_file(), &ent_env).unwrap();

    let cfg_ent = Command::new("docker")
        .args([
            "compose",
            "--env-file",
            &paths.env_file().display().to_string(),
            "-f",
            &paths.compose_file().display().to_string(),
            "config",
            "--services",
        ])
        .output()
        .unwrap();
    assert!(cfg_ent.status.success());
    let mut ent_svcs: Vec<String> = String::from_utf8_lossy(&cfg_ent.stdout)
        .lines()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    ent_svcs.sort();
    assert_eq!(ent_svcs, vec!["computer", "worker"]);

    // 3. Explicit profiles (`COMPOSE_PROFILES=direct,https,voice-local`) enable `caddy`
    //    and safely ignore the legacy `voice-local` profile from older `.env` files.
    let mut prof_env = personal_env;
    prof_env.insert(
        "COMPOSE_PROFILES".to_owned(),
        "direct,https,voice-local".to_owned(),
    );
    prof_env.insert("BOTSEAT_ACCESS_MODE".to_owned(), "https".to_owned());
    write_env_file(&paths.env_file(), &prof_env).unwrap();

    let cfg_prof = Command::new("docker")
        .args([
            "compose",
            "--env-file",
            &paths.env_file().display().to_string(),
            "-f",
            &paths.compose_file().display().to_string(),
            "config",
            "--services",
        ])
        .output()
        .unwrap();
    assert!(cfg_prof.status.success());
    let mut prof_svcs: Vec<String> = String::from_utf8_lossy(&cfg_prof.stdout)
        .lines()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    prof_svcs.sort();
    assert_eq!(prof_svcs, vec!["caddy", "computer", "worker"]);

    // 4. BYO Sandbox non-docker modes (`none` / cloud sandbox) with `COMPOSE_PROFILES=worker-only`
    //    MUST resolve strictly to `["worker"]` (ZERO `computer` service!).
    for provider in [SandboxProviderKind::None, SandboxProviderKind::Wuying] {
        let worker_only_env = generate_initial_env("0.1.0", 18787, 0, 0, 4, provider);
        assert_eq!(worker_only_env["COMPOSE_PROFILES"], "worker-only");
        assert_eq!(worker_only_env["BOTSEAT_COMPUTER_URL"], "");
        write_env_file(&paths.env_file(), &worker_only_env).unwrap();

        let cfg_wo = Command::new("docker")
            .args([
                "compose",
                "--env-file",
                &paths.env_file().display().to_string(),
                "-f",
                &paths.compose_file().display().to_string(),
                "config",
                "--services",
            ])
            .output()
            .unwrap();
        assert!(
            cfg_wo.status.success(),
            "worker-only docker compose config failed for {provider}: {}",
            String::from_utf8_lossy(&cfg_wo.stderr)
        );
        let wo_svcs: Vec<String> = String::from_utf8_lossy(&cfg_wo.stdout)
            .lines()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(
            wo_svcs,
            vec!["worker"],
            "COMPOSE_PROFILES=worker-only must NOT include computer service"
        );
    }

    // 5. Stacking `worker-only,https` resolves strictly to `["caddy", "worker"]` (still NO `computer`).
    let mut wo_https = generate_initial_env("0.1.0", 18787, 0, 0, 4, SandboxProviderKind::None);
    wo_https.insert(
        "COMPOSE_PROFILES".to_owned(),
        "worker-only,https".to_owned(),
    );
    wo_https.insert("BOTSEAT_ACCESS_MODE".to_owned(), "https".to_owned());
    write_env_file(&paths.env_file(), &wo_https).unwrap();
    let cfg_wo_https = Command::new("docker")
        .args([
            "compose",
            "--env-file",
            &paths.env_file().display().to_string(),
            "-f",
            &paths.compose_file().display().to_string(),
            "config",
            "--services",
        ])
        .output()
        .unwrap();
    assert!(cfg_wo_https.status.success());
    let mut wo_https_svcs: Vec<String> = String::from_utf8_lossy(&cfg_wo_https.stdout)
        .lines()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    wo_https_svcs.sort();
    assert_eq!(wo_https_svcs, vec!["caddy", "worker"]);
}

#[test]
fn real_docker_dual_container_stub_lifecycle_with_real_health_probe_and_zero_leftovers() {
    if !docker_is_ready() {
        eprintln!("Skipping real Docker dual-container E2E test: Docker daemon unavailable");
        return;
    }
    let Some(base_img) = find_local_alpine_image() else {
        eprintln!("Skipping real Docker dual-container E2E test: no local alpine image cached");
        return;
    };

    let tmp = tempfile::tempdir().unwrap();
    let paths = InstallationPaths::new(tmp.path().to_path_buf());
    let project_name = format!("botseat_e2e_{}", std::process::id());

    let free_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let mut env_map =
        default_personal_env("0.1.0", free_port, 256 * 1024 * 1024, 128 * 1024 * 1024, 2);
    let auth_secret = env_map["BOTSEAT_AUTH_SECRET"].clone();
    env_map.insert("BOTSEAT_PORT".to_owned(), "8787".to_owned());
    write_env_file(&paths.env_file(), &env_map).unwrap();

    // Stub dual-container compose serving a REAL HTTP `/api/v0/health` endpoint via BusyBox `nc`
    // inside `worker` (bound to `127.0.0.1:${BOTSEAT_API_PORT}:8787`) — ZERO health-skip shortcuts!
    let stub_compose = format!(
        r#"services:
  worker:
    image: {base_img}
    entrypoint: ["/bin/sh", "-c"]
    command:
      - |
        echo "worker starting with secret BOTSEAT_AUTH_SECRET=$BOTSEAT_AUTH_SECRET"
        BODY='{{"status":"ready","release":{{"releaseVersion":"0.1.0"}}}}'
        LEN=$$(printf '%s' "$$BODY" | wc -c)
        trap 'exit 0' TERM INT
        while true; do
          printf 'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s' "$$LEN" "$$BODY" | nc -l -p 8787 >/dev/null 2>&1 || sleep 1
        done
    stop_grace_period: 60s
    ports:
      - "127.0.0.1:${{BOTSEAT_API_PORT}}:8787"
    environment:
      BOTSEAT_AUTH_SECRET: "${{BOTSEAT_AUTH_SECRET}}"
      BOTSEAT_SERVER_KIND: "${{BOTSEAT_SERVER_KIND:-personal}}"
      BOTSEAT_DB_MODE: "${{BOTSEAT_DB_MODE:-embedded}}"
    volumes:
      - botseat_worker_pg:/data/postgres
      - botseat_agent_data:/data/agent-data
      - botseat_workspace:/workspace:ro
      - botseat_voice_models:/voice-models
    depends_on:
      - computer

  computer:
    image: {base_img}
    entrypoint: ["/bin/sh", "-c"]
    command:
      - |
        echo "computer box-init ready"
        trap 'exit 0' TERM INT
        while true; do sleep 1; done
    stop_grace_period: 30s
    mem_limit: "256m"
    memswap_limit: "256m"
    volumes:
      - botseat_agent_data:/home/box/agent-data
      - botseat_workspace:/workspace

volumes:
  botseat_worker_pg:
  botseat_agent_data:
  botseat_workspace:
  botseat_voice_models:
"#
    );
    write_atomic_0600(&paths.compose_file(), stub_compose.as_bytes()).unwrap();

    let mut manifest = InstallationManifest::new(
        "0.1.0",
        "jingyi0605/BotSeat",
        "https://example.com/compose.yaml",
        &project_name,
        EngineKind::External,
    );
    manifest.owner_username = Some("alice".to_owned());
    manifest.write(&paths.manifest_file()).unwrap();

    let _cleanup = ComposeCleanupGuard {
        project: project_name.clone(),
        compose_file: paths.compose_file(),
        env_file: paths.env_file(),
    };

    let dir_s = tmp.path().display().to_string();
    // Isolate HOME to tmp so OS LaunchAgent files stay inside tempdir, while keeping Docker CLI plugins via DOCKER_CONFIG.
    let fake_home = tmp.path().join("home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let real_docker_cfg = std::env::var("DOCKER_CONFIG")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}/.docker",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_owned())
            )
        });

    // 1. Start real dual-container stack via `botseat start` (NO skip env vars — waits for real HTTP `/api/v0/health`!).
    let start_out = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "start"])
        .env("HOME", &fake_home)
        .env("DOCKER_CONFIG", &real_docker_cfg)
        .output()
        .unwrap();
    assert!(
        start_out.status.success(),
        "botseat start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );

    // 2. Verify read-only `botseat status` exits 0 and `status --json` reports `running` + `healthReady: true`!
    let status_text = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "status"])
        .output()
        .unwrap();
    assert_eq!(
        status_text.status.code(),
        Some(0),
        "expected status exit 0, got stderr: {}",
        String::from_utf8_lossy(&status_text.stderr)
    );
    let status_json = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "status", "--json"])
        .output()
        .unwrap();
    assert!(status_json.status.success());
    let st_val: serde_json::Value = serde_json::from_slice(&status_json.stdout).unwrap();
    assert_eq!(st_val["stack"]["state"], "running");
    assert_eq!(st_val["stack"]["healthReady"], true);
    assert_eq!(st_val["stack"]["healthVersion"], "0.1.0");

    // 3. Inspect containers with `--json --stats` and confirm strictly 2 running containers + real non-zero disk stats!
    let containers_out = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "containers", "--json", "--stats"])
        .output()
        .unwrap();
    assert!(containers_out.status.success());
    let snap: serde_json::Value = serde_json::from_slice(&containers_out.stdout).unwrap();
    assert_eq!(snap["engineRunning"], true);
    let arr = snap["containers"].as_array().unwrap();
    assert_eq!(
        arr.len(),
        2,
        "expected strictly 2 core containers, got {arr:?}"
    );
    for c in arr {
        assert_eq!(c["state"], "running");
    }
    assert!(
        snap["totalDiskUsageBytes"].as_u64().unwrap_or(0) > 0,
        "expected real non-zero totalDiskUsageBytes, got {snap}"
    );

    // 4. Fetch redacted `logs worker --json` and prove `.env` secret was scrubbed!
    let logs_out = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "logs", "worker", "--tail", "50", "--json"])
        .output()
        .unwrap();
    assert!(logs_out.status.success());
    let logs_text = String::from_utf8_lossy(&logs_out.stdout);
    assert!(
        !logs_text.contains(&auth_secret),
        "secret leaked in logs --json!"
    );
    assert!(logs_text.contains("[REDACTED]"));

    // 5. Restart single service `computer` via `botseat restart computer`.
    let restart_out = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "restart", "computer"])
        .output()
        .unwrap();
    assert!(
        restart_out.status.success(),
        "botseat restart computer failed: {}",
        String::from_utf8_lossy(&restart_out.stderr)
    );

    // 6. Stop via `botseat stop` (graceful `-t 60`).
    let stop_out = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "stop"])
        .env("HOME", &fake_home)
        .env("DOCKER_CONFIG", &real_docker_cfg)
        .output()
        .unwrap();
    assert!(stop_out.status.success());

    // 7. Uninstall `--yes --purge` removes containers, volumes, and install dir completely.
    let purge_out = Command::new(botseat_bin())
        .args(["--dir", &dir_s, "uninstall", "--yes", "--purge"])
        .env("HOME", &fake_home)
        .env("DOCKER_CONFIG", &real_docker_cfg)
        .output()
        .unwrap();
    assert!(purge_out.status.success());

    // 8. Verify ZERO containers remain for this project!
    let leftover = Command::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            &format!("label=com.docker.compose.project={project_name}"),
            "--format",
            "{{.ID}}",
        ])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&leftover.stdout).trim().is_empty(),
        "Leftover containers detected!"
    );
}
