//! Local OutcomeGo (Docker Compose) discovery, loopback PostgreSQL bridge, and volume extractor.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::errors::{CliError, CliResult};
use crate::migrate_source::ssh::parse_probe_output;
use crate::migrate_source::{
    DiscoverOutcomeGoResponse, SourceTransportKind, expand_local_tilde, parse_env_text,
    shell_quote, unpack_tar_gz_reader_safely_with_progress,
};

fn candidate_local_dirs(custom_dir: Option<&Path>, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = custom_dir {
        dirs.push(expand_local_tilde(&d.to_string_lossy(), env));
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
            dirs.push(PathBuf::from(home.trim()).join("outcomego"));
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
                    && (text.contains("botseat_postgres") || text.contains("outcomego_postgres"))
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
                    .get("OUTCOMEGO_AUTH_SECRET")
                    .or_else(|| parsed.get("BOTSEAT_AUTH_SECRET"))
                    .is_some_and(|s| !s.trim().is_empty());
                if let Some(v) = parsed
                    .get("OUTCOMEGO_VERSION")
                    .or_else(|| parsed.get("BOTSEAT_VERSION"))
                {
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

    if let Ok(srv_out) = Command::new("docker")
        .args([
            "ps",
            "-aq",
            "--filter",
            "label=com.docker.compose.service=server",
        ])
        .output()
        && srv_out.status.success()
    {
        for cid in String::from_utf8_lossy(&srv_out.stdout)
            .lines()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let proj = Command::new("docker")
                .args([
                    "inspect",
                    "-f",
                    "{{index .Config.Labels \"com.docker.compose.project\"}}",
                    cid,
                ])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_default();
            if proj.is_empty() {
                continue;
            }
            if let Ok(env_out) = Command::new("docker")
                .args([
                    "inspect",
                    "-f",
                    "{{range .Config.Env}}{{println .}}{{end}}",
                    cid,
                ])
                .output()
                && env_out.status.success()
            {
                let env_map = parse_env_text(&String::from_utf8_lossy(&env_out.stdout));
                let ver = env_map
                    .get("OUTCOMEGO_VERSION")
                    .or_else(|| env_map.get("BOTSEAT_VERSION"))
                    .map(|s| s.trim())
                    .unwrap_or("");
                let has_auth = env_map
                    .get("OUTCOMEGO_AUTH_SECRET")
                    .or_else(|| env_map.get("BOTSEAT_AUTH_SECRET"))
                    .is_some_and(|s| !s.trim().is_empty());
                lines.push(format!(
                    "CENV|{proj}|{ver}|{}",
                    if has_auth { 1 } else { 0 }
                ));
            }
        }
    }

    parse_probe_output(&lines.join("\n"), SourceTransportKind::Local, None)
}

/// Stop local OutcomeGo app containers (`server`, `worker`, `computer`, `voice-local`) while
/// keeping `postgres` and all volumes completely intact.
pub fn stop_local_outcomego_app_services(compose_project: &str) -> CliResult<Vec<String>> {
    let mut stopped = Vec::new();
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
            .output()?;
        if !out.status.success() {
            return Err(CliError::unknown(format!(
                "Could not list source {svc} containers. Already stopped: {stopped:?}"
            )));
        }
        for cid in String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            if !Command::new("docker")
                .args(["stop", "-t", "20", cid])
                .output()?
                .status
                .success()
            {
                return Err(CliError::unknown(format!(
                    "Could not stop source {svc}. Already stopped: {stopped:?}"
                )));
            }
            stopped.push(svc.to_string());
        }
    }
    Ok(stopped)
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
    on_stop: Option<&mut dyn FnMut()>,
) -> CliResult<LocalPgBridgeGuard> {
    // Check if an existing postgres container already has a published loopback port.
    let listing = Command::new("docker")
        .args([
            "ps",
            "--filter",
            &format!("label=com.docker.compose.project={compose_project}"),
            "--filter",
            "label=com.docker.compose.service=postgres",
            "--format",
            "{{.Names}}",
        ])
        .output()?;
    if !listing.status.success() {
        return Err(CliError::unknown(
            "Could not list the source PostgreSQL containers",
        ));
    }
    let names = String::from_utf8_lossy(&listing.stdout);
    let existing_ctr = names
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut pg_image = "postgres:17-alpine".to_owned();
    if let Some(ctr) = existing_ctr {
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
        let Some(stopped) = on_stop else {
            return Err(CliError::invalid_input(
                "Source PostgreSQL has no published port. Enable Pause source or publish a loopback port.",
            ));
        };
        if !Command::new("docker")
            .args(["stop", "-t", "15", ctr])
            .output()?
            .status
            .success()
        {
            return Err(CliError::unknown(
                "Could not stop source PostgreSQL for the temporary bridge",
            ));
        }
        stopped();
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

/// Best-effort probe of approximate byte sizes for local Docker volumes in a single helper call.
pub fn probe_local_volume_sizes(targets: &[(&str, Option<&str>)]) -> BTreeMap<String, u64> {
    if targets.is_empty() {
        return BTreeMap::new();
    }
    let img = pick_local_helper_image();
    let mut args = vec!["run".to_owned(), "--rm".to_owned()];
    let mut du_cmds = String::new();
    for (idx, (vol, sub)) in targets.iter().enumerate() {
        args.push("-v".to_owned());
        args.push(format!("{vol}:/v{idx}:ro"));
        let target_path = match sub.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sp) => format!("/v{idx}/{}", sp.trim_start_matches('/')),
            None => format!("/v{idx}"),
        };
        let path_q = shell_quote(&target_path);
        du_cmds.push_str(&format!(
            "if [ -d {path_q} ]; then kb=$(du -sk {path_q} 2>/dev/null | awk '{{print $1}}'); echo \"SZ|{idx}|${{kb:-0}}\"; fi; "
        ));
    }
    args.extend([
        "--entrypoint".to_owned(),
        "sh".to_owned(),
        img,
        "-c".to_owned(),
        du_cmds,
    ]);
    let mut out_map = BTreeMap::new();
    if let Ok(out) = Command::new("docker").args(&args).output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(rest) = line.trim().strip_prefix("SZ|")
                && let Some((idx_s, kb_s)) = rest.split_once('|')
                && let (Ok(idx), Ok(kb)) = (idx_s.parse::<usize>(), kb_s.trim().parse::<u64>())
                && let Some((vol, _)) = targets.get(idx)
            {
                out_map.insert((*vol).to_owned(), kb.saturating_mul(1024));
            }
        }
    }
    out_map
}

/// Stream a local Docker volume (or subdirectory) via `tar -czf -` and safely unpack into `dst_dir`.
pub fn pull_local_volume_to_dir(
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
) -> CliResult<u64> {
    pull_local_volume_to_dir_with_progress(volume_name, sub_path, dst_dir, |_, _| {})
}

/// Same as `pull_local_volume_to_dir`, reporting periodic `(files_unpacked, bytes_unpacked)`.
pub fn pull_local_volume_to_dir_with_progress<F: FnMut(u64, u64)>(
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
    on_progress: F,
) -> CliResult<u64> {
    let img = pick_local_helper_image();
    let src_dir = match sub_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sp) => format!("/src/{}", sp.trim_start_matches('/')),
        None => "/src".to_owned(),
    };
    let mut child = Command::new("docker")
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
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            CliError::unknown(format!(
                "Failed to extract local Docker volume '{volume_name}': {e}"
            ))
        })?;

    let stdout = child.stdout.take().ok_or_else(|| {
        CliError::unknown(format!(
            "Failed to capture stdout for local Docker volume '{volume_name}'"
        ))
    })?;
    let stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        use std::io::Read as _;
        let mut buf = String::new();
        if let Some(mut s) = stderr {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });

    let unpack_res = unpack_tar_gz_reader_safely_with_progress(stdout, dst_dir, on_progress);
    let status = child.wait().map_err(|e| {
        CliError::unknown(format!(
            "Failed waiting for local Docker volume '{volume_name}': {e}"
        ))
    })?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        return Err(CliError::unknown(format!(
            "Failed to read local Docker volume '{volume_name}': {}",
            stderr_text.trim()
        )));
    }
    unpack_res
}

/// Roll back only paths in the staged tree, including a partially extracted archive.
pub struct DockerRestore<'a> {
    runner: &'a dyn crate::process::CommandRunner,
    rollback: Option<crate::process::CommandSpec>,
}

impl DockerRestore<'_> {
    pub fn commit(mut self) {
        self.rollback = None;
    }
}

impl Drop for DockerRestore<'_> {
    fn drop(&mut self) {
        if let Some(cmd) = self.rollback.take()
            && !self.runner.run(&cmd).is_ok_and(|out| out.success())
        {
            eprintln!(
                "Could not finish removing imported Docker files. Check the destination volumes before retrying."
            );
        }
    }
}

fn rollback_paths(src: &Path, dest: &str, script: &mut String) -> CliResult<()> {
    for item in std::fs::read_dir(src)? {
        let entry = item?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| CliError::invalid_input("Invalid migration filename"))?;
        let path = format!("{dest}/{name}");
        let quoted = super::shell_quote(&path);
        if entry.file_type()?.is_dir() {
            rollback_paths(&entry.path(), &path, script)?;
            script.push_str(&format!("rmdir {quoted} 2>/dev/null || true\n"));
        } else {
            script.push_str(&format!("rm -f {quoted} || failed=1\n"));
        }
    }
    Ok(())
}

pub fn restore_docker_volumes<'a>(
    provider: &dyn crate::engine::EngineProvider,
    runner: &'a dyn crate::process::CommandRunner,
    staging: &Path,
    project: &str,
) -> CliResult<Option<DockerRestore<'a>>> {
    let mut args = vec!["run".to_string(), "--rm".into(), "-i".into()];
    let mut tar_buf = Vec::new();
    let mut cleanup = String::new();
    {
        let enc = flate2::write::GzEncoder::new(&mut tar_buf, flate2::Compression::default());
        let mut tar = tar::Builder::new(enc);
        for (name, suffix) in [
            ("assets", "assets"),
            ("workspace", "workspace"),
            ("agent-data", "agent_data"),
        ] {
            let src = staging.join(name);
            if src.is_dir() {
                args.extend([
                    "-v".into(),
                    format!("{project}_botseat_{suffix}:/dst/{name}"),
                ]);
                rollback_paths(&src, &format!("/dst/{name}"), &mut cleanup)?;
                tar.append_dir_all(name, src)?;
            }
        }
        tar.into_inner()?.finish()?;
    }
    if cleanup.is_empty() {
        return Ok(None);
    }
    args.extend([
        "--entrypoint".into(),
        "sh".into(),
        pick_local_helper_image(),
    ]);
    publish_archive(runner, provider.docker_command(&args), tar_buf, cleanup).map(Some)
}

fn publish_archive(
    runner: &dyn crate::process::CommandRunner,
    helper: crate::process::CommandSpec,
    tar_buf: Vec<u8>,
    mut cleanup: String,
) -> CliResult<DockerRestore<'_>> {
    // Check all mounts before arming rollback. A conflict must leave existing files untouched.
    let check = helper.clone().args([
        "-ec",
        r#"for dir in /dst/*; do
  contents=$(ls -A "$dir")
  if [ -n "$contents" ]; then echo "Target volume $dir is not empty" >&2; exit 1; fi
done"#,
    ]);
    let out = runner.run(&check)?;
    if !out.success() {
        return Err(CliError::unknown(format!(
            "Cannot restore Docker volumes: {}",
            out.stderr.trim()
        )));
    }
    cleanup.push_str("exit ${failed:-0}\n");
    let guard = DockerRestore {
        runner,
        rollback: Some(helper.clone().arg("-s").stdin(cleanup.into_bytes())),
    };
    let out = runner.run(&helper.args(["-ec", "tar -xzkf - -C /dst"]).stdin(tar_buf))?;
    if !out.success() {
        return Err(CliError::unknown(format!(
            "Failed to restore Docker volumes: {}",
            out.stderr.trim()
        )));
    }
    Ok(guard)
}

#[test]
#[ignore = "requires Docker with a cached helper image"]
fn docker_publication_rolls_back_until_commit_and_preserves_conflicts() {
    let provider = crate::engine::external::ExternalEngine;
    let runner = crate::process::SystemCommandRunner;
    let project = format!("bstest{}", uuid::Uuid::new_v4().simple());
    struct Volume(String);
    impl Drop for Volume {
        fn drop(&mut self) {
            let _ = Command::new("docker")
                .args(["volume", "rm", &self.0])
                .output();
        }
    }
    let volume = Volume(format!("{project}_botseat_workspace"));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("workspace/sub");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("test's file"), "original").unwrap();
    let restore = || restore_docker_volumes(&provider, &runner, tmp.path(), &project);
    // Force a real extraction failure after the first file by repeating its name with tar -k.
    let helper = crate::process::CommandSpec::new("docker").args([
        "run",
        "--rm",
        "-i",
        "-v",
        &format!("{}:/dst/workspace", volume.0),
        "--entrypoint",
        "sh",
        &pick_local_helper_image(),
    ]);
    let mut broken = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let tree = tmp.path().join("workspace");
    broken.append_dir_all("workspace", &tree).unwrap();
    broken.append_dir_all("workspace", &tree).unwrap();
    let mut cleanup = String::new();
    rollback_paths(&tree, "/dst/workspace", &mut cleanup).unwrap();
    let err = publish_archive(
        &runner,
        helper,
        broken.into_inner().unwrap().finish().unwrap(),
        cleanup,
    )
    .err()
    .unwrap();
    assert!(
        err.message.contains("Failed to restore Docker volumes"),
        "{err}"
    );
    // Dropping before commit simulates a failed database commit.
    drop(restore().unwrap().unwrap());
    restore().unwrap().unwrap().commit();
    std::fs::write(dir.join("test's file"), "replacement").unwrap();
    assert!(restore().is_err());
    let out = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{}:/src:ro", volume.0),
            "--entrypoint",
            "cat",
            &pick_local_helper_image(),
            "/src/sub/test's file",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"original");
}
