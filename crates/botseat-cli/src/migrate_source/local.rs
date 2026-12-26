//! Local OutcomeGo (Docker Compose) discovery, loopback PostgreSQL bridge, and volume extractor.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::errors::{CliError, CliResult};
use crate::migrate_source::ssh::parse_probe_output;
use crate::migrate_source::{
    DiscoverOutcomeGoResponse, SourceTransportKind, parse_env_text, unpack_tar_gz_bytes_safely,
};

fn candidate_local_dirs(custom_dir: Option<&Path>, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = custom_dir {
        dirs.push(d.to_path_buf());
    }
    for key in ["OUTCOMEGO_HOME", "BOTSEAT_HOME"] {
        if let Some(v) = env.get(key).filter(|s| !s.trim().is_empty()) {
            dirs.push(PathBuf::from(v.trim()));
        }
    }
    if cfg!(windows) {
        let local_app = env
            .get("LOCALAPPDATA")
            .cloned()
            .or_else(|| {
                env.get("USERPROFILE")
                    .map(|u| format!("{u}\\AppData\\Local"))
            })
            .unwrap_or_default();
        if !local_app.is_empty() {
            for name in ["botSeat", "BotSeat", "OutcomeGo", "outcomeGo"] {
                dirs.push(PathBuf::from(&local_app).join(name));
            }
        }
    } else {
        if let Some(xdg) = env.get("XDG_CONFIG_HOME").filter(|s| !s.trim().is_empty()) {
            dirs.push(PathBuf::from(xdg.trim()).join("botseat"));
            dirs.push(PathBuf::from(xdg.trim()).join("outcomego"));
        }
        if let Some(home) = env.get("HOME").filter(|s| !s.trim().is_empty()) {
            dirs.push(PathBuf::from(home.trim()).join(".botseat"));
            dirs.push(PathBuf::from(home.trim()).join(".outcomego"));
        }
    }

    let mut deduped = Vec::new();
    for d in dirs {
        if !deduped.contains(&d) {
            deduped.push(d);
        }
    }
    deduped
}

/// Discover local OutcomeGo Docker installations on the current machine (strictly read-only).
pub fn discover_local_instances(
    custom_dir: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> CliResult<DiscoverOutcomeGoResponse> {
    let mut lines = Vec::new();
    let docker_ok = Command::new("docker")
        .arg("info")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());

    if !docker_ok {
        // Still inspect local directories so users get an informative discovery warning.
        lines.push("DOCKER_UNAVAILABLE=1".to_owned());
        return parse_probe_output(&lines.join("\n"), SourceTransportKind::Local, None);
    }

    lines.push("DOCKER_OK=1".to_owned());
    for dir in candidate_local_dirs(custom_dir, env) {
        if !dir.is_dir() {
            continue;
        }
        let mut has_compose = false;
        let mut is_legacy = false;
        for fname in ["docker-compose.yml", "compose.yaml", "compose.yml"] {
            let p = dir.join(fname);
            if p.is_file() {
                has_compose = true;
                if let Ok(text) = std::fs::read_to_string(&p)
                    && text.contains("botseat_postgres")
                {
                    is_legacy = true;
                }
            }
        }
        let env_path = dir.join(".env");
        let mut has_env = false;
        let mut has_auth = false;
        let mut ver = String::new();
        let mut proj = String::new();
        if env_path.is_file() {
            has_env = true;
            if let Ok(raw) = std::fs::read_to_string(&env_path) {
                let parsed = parse_env_text(&raw);
                has_auth = parsed
                    .get("BOTSEAT_AUTH_SECRET")
                    .is_some_and(|s| !s.trim().is_empty());
                if let Some(v) = parsed.get("BOTSEAT_VERSION") {
                    ver = v.clone();
                }
                if let Some(p) = parsed.get("COMPOSE_PROJECT_NAME") {
                    proj = p.clone();
                }
            }
        }
        let manifest_path = dir.join("installation.json");
        if manifest_path.is_file()
            && let Ok(raw) = std::fs::read_to_string(&manifest_path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            if proj.is_empty()
                && let Some(p) = val.get("projectName").and_then(|v| v.as_str())
            {
                proj = p.to_owned();
            }
            if ver.is_empty()
                && let Some(v) = val.get("version").and_then(|v| v.as_str())
            {
                ver = v.to_owned();
            }
        }
        if has_compose || has_env {
            lines.push(format!(
                "DIR|{}|{}|{}|{}|{}",
                dir.display(),
                proj,
                ver,
                if is_legacy { 1 } else { 0 },
                if has_auth { 1 } else { 0 }
            ));
        }
    }

    if let Ok(vol_out) = Command::new("docker")
        .args(["volume", "ls", "--format", "VOL|{{.Name}}"])
        .output()
        && vol_out.status.success()
    {
        for l in String::from_utf8_lossy(&vol_out.stdout).lines() {
            lines.push(l.to_owned());
        }
    }

    if let Ok(ps_out) = Command::new("docker")
        .args([
            "ps",
            "-a",
            "--format",
            "CTR|{{.Names}}|{{.Label \"com.docker.compose.project\"}}|{{.Label \"com.docker.compose.service\"}}|{{.Label \"com.docker.compose.project.working_dir\"}}|{{.State}}",
        ])
        .output()
        && ps_out.status.success()
    {
        for l in String::from_utf8_lossy(&ps_out.stdout).lines() {
            lines.push(l.to_owned());
        }
    }

    parse_probe_output(&lines.join("\n"), SourceTransportKind::Local, None)
}

/// Stop local OutcomeGo app containers (`server`, `worker`, `computer`, `voice-local`) while
/// keeping `postgres` and all volumes completely intact.
pub fn stop_local_outcomego_app_services(compose_project: &str) -> CliResult<()> {
    for svc in ["server", "worker", "computer", "voice-local"] {
        let out = Command::new("docker")
            .args([
                "ps",
                "-q",
                "--filter",
                &format!("label=com.docker.compose.project={compose_project}"),
                "--filter",
                &format!("label=com.docker.compose.service={svc}"),
            ])
            .output();
        if let Ok(o) = out
            && o.status.success()
        {
            for cid in String::from_utf8_lossy(&o.stdout).lines() {
                let cid = cid.trim();
                if !cid.is_empty() {
                    let _ = Command::new("docker")
                        .args(["stop", "-t", "20", cid])
                        .status();
                }
            }
        }
    }
    Ok(())
}

/// RAII temporary local PostgreSQL 17 loopback bridge container mounting OutcomeGo's `botseat_postgres`.
pub struct LocalPgBridgeGuard {
    pub local_port: u16,
    container_name: Option<String>,
}

impl Drop for LocalPgBridgeGuard {
    fn drop(&mut self) {
        if let Some(cname) = &self.container_name {
            let _ = Command::new("docker")
                .args(["rm", "-f", cname])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Expose a local OutcomeGo PostgreSQL 17 volume strictly on `127.0.0.1:<ephemeral_port>` for
/// direct `botseat-db` read-only snapshot export.
pub fn open_local_pg_bridge(
    compose_project: &str,
    pg_volume: &str,
    pg_user: &str,
    pg_password: &str,
    pg_db: &str,
) -> CliResult<LocalPgBridgeGuard> {
    // Check if an existing postgres container already has a published loopback port.
    let existing_ctr = Command::new("docker")
        .args([
            "ps",
            "--filter",
            &format!("label=com.docker.compose.project={compose_project}"),
            "--filter",
            "label=com.docker.compose.service=postgres",
            "--format",
            "{{.Names}}",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });

    let mut pg_image = "postgres:17-alpine".to_owned();
    if let Some(ctr) = &existing_ctr {
        if let Ok(port_out) = Command::new("docker")
            .args(["port", ctr, "5432/tcp"])
            .output()
            && port_out.status.success()
            && let Some(port) = String::from_utf8_lossy(&port_out.stdout)
                .lines()
                .next()
                .and_then(|l| l.rsplit_once(':'))
                .and_then(|(_, p)| p.trim().parse::<u16>().ok())
        {
            return Ok(LocalPgBridgeGuard {
                local_port: port,
                container_name: None,
            });
        }
        if let Ok(img_out) = Command::new("docker")
            .args(["inspect", "-f", "{{.Config.Image}}", ctr])
            .output()
            && img_out.status.success()
        {
            let img = String::from_utf8_lossy(&img_out.stdout).trim().to_owned();
            if !img.is_empty() {
                pg_image = img;
            }
        }
        // Gracefully stop the original postgres container before mounting the same data volume.
        let _ = Command::new("docker")
            .args(["stop", "-t", "15", ctr])
            .status();
    }

    let local_port = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| CliError::unknown(format!("Failed to allocate local PG bridge port: {e}")))?
        .local_addr()?
        .port();
    let cname = format!(
        "botseat-og-local-pg-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );

    let run_out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &cname,
            "-p",
            &format!("127.0.0.1:{local_port}:5432"),
            "-e",
            &format!("POSTGRES_USER={pg_user}"),
            "-e",
            &format!("POSTGRES_PASSWORD={pg_password}"),
            "-e",
            &format!("POSTGRES_DB={pg_db}"),
            "-v",
            &format!("{pg_volume}:/var/lib/postgresql/data"),
            &pg_image,
        ])
        .output()
        .map_err(|e| CliError::unknown(format!("Failed to start local PG17 bridge: {e}")))?;
    if !run_out.status.success() {
        return Err(CliError::unknown(format!(
            "Failed to start temporary OutcomeGo PG17 bridge container: {}",
            String::from_utf8_lossy(&run_out.stderr).trim()
        )));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let ready = Command::new("docker")
            .args(["exec", &cname, "pg_isready", "-U", pg_user, "-d", pg_db])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ready {
            break;
        }
        if Instant::now() >= deadline {
            let _ = Command::new("docker").args(["rm", "-f", &cname]).status();
            return Err(CliError::unknown(
                "Timed out waiting for temporary local OutcomeGo PG17 bridge.",
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    Ok(LocalPgBridgeGuard {
        local_port,
        container_name: Some(cname),
    })
}

fn pick_local_helper_image() -> String {
    for cand in [
        "alpine:3.22",
        "alpine:latest",
        "postgres:17-alpine",
        "busybox:latest",
    ] {
        let ok = Command::new("docker")
            .args(["image", "inspect", cand])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return cand.to_owned();
        }
    }
    "alpine:3.22".to_owned()
}

/// Stream a local Docker volume (or subdirectory) via `tar -czf -` and safely unpack into `dst_dir`.
pub fn pull_local_volume_to_dir(
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
) -> CliResult<u64> {
    let img = pick_local_helper_image();
    let src_dir = match sub_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sp) => format!("/src/{}", sp.trim_start_matches('/')),
        None => "/src".to_owned(),
    };
    let out = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{volume_name}:/src:ro"),
            "--entrypoint",
            "sh",
            &img,
            "-c",
            "if [ -d \"$1\" ]; then tar -czf - -C \"$1\" .; fi",
            "_",
            &src_dir,
        ])
        .output()
        .map_err(|e| {
            CliError::unknown(format!(
                "Failed to extract local Docker volume '{volume_name}': {e}"
            ))
        })?;
    if !out.status.success() {
        return Err(CliError::unknown(format!(
            "Failed to read local Docker volume '{volume_name}': {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    unpack_tar_gz_bytes_safely(&out.stdout, dst_dir)
}

/// Push a local host directory into a target Docker volume via the active `EngineProvider`
/// (supports both external Docker and managed Lima/WSL2 engines).
pub fn push_dir_to_docker_volume_via_provider(
    provider: &dyn crate::engine::EngineProvider,
    runner: &dyn crate::process::CommandRunner,
    src_dir: &Path,
    volume_name: &str,
) -> CliResult<()> {
    if !src_dir.is_dir() {
        return Ok(());
    }
    let mut tar_buf = Vec::new();
    {
        let enc = flate2::write::GzEncoder::new(&mut tar_buf, flate2::Compression::default());
        let mut tar = tar::Builder::new(enc);
        tar.append_dir_all(".", src_dir)?;
        let enc = tar.into_inner()?;
        enc.finish()?;
    }
    let img = pick_local_helper_image();
    let mut spec = provider.docker_command(&[
        "run".to_owned(),
        "--rm".to_owned(),
        "-i".to_owned(),
        "-v".to_owned(),
        format!("{volume_name}:/dst"),
        "--entrypoint".to_owned(),
        "sh".to_owned(),
        img,
        "-c".to_owned(),
        "tar -xzf - -C /dst".to_owned(),
    ]);
    spec.stdin = Some(tar_buf);
    let out = runner.run(&spec)?;
    if !out.success() {
        return Err(CliError::unknown(format!(
            "Failed to restore files into Docker volume '{volume_name}': {}",
            out.stderr.trim()
        )));
    }
    Ok(())
}
