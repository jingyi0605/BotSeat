//! Native OpenSSH transport for discovering and pulling OutcomeGo instances from remote hosts.
//!
//! Uses host OpenSSH (`ssh`), supporting:
//! - Default keys / `~/.ssh/config` / `ssh-agent` (`-o BatchMode=yes`)
//! - Explicit private key file (`-i <path>`) with optional passphrase via `SSH_ASKPASS`
//! - Password authentication via `SSH_ASKPASS` + `SSH_ASKPASS_REQUIRE=force` using `botseat` itself
//!   as a one-shot internal askpass helper (keeping binary stdout streams completely uncorrupted).

use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

use crate::config::atomic::write_atomic_0600;
use crate::errors::{CliError, CliResult};
use crate::migrate_source::{
    DiscoverOutcomeGoResponse, DiscoveredOutcomeGoInstance, MIGRATE_DISCOVER_SCHEMA_VERSION,
    SourceTransportKind, SshAuthSpec, SshConnectionSpec, expand_local_tilde,
    legacy_postgres_volume_project, shell_quote, volume_matches_legacy_project,
};

pub const INTERNAL_SSH_ASKPASS_ENV: &str = "BOTSEAT_INTERNAL_SSH_ASKPASS_FILE";

/// Fast-path handler invoked at the top of `botseat_cli::run_main()` when OpenSSH calls back into
/// `botseat` as `SSH_ASKPASS`. Reads the ephemeral `0600` secret file, prints it to stdout, and exits.
pub fn maybe_handle_internal_ssh_askpass() -> Option<i32> {
    let secret_path = std::env::var_os(INTERNAL_SSH_ASKPASS_ENV)?;
    match std::fs::read_to_string(&secret_path) {
        Ok(secret) => {
            println!("{secret}");
            Some(0)
        }
        Err(_) => Some(1),
    }
}

/// RAII holder for an ephemeral `0600` secret file used by `SSH_ASKPASS`.
struct AskPassGuard {
    _temp_dir: TempDir,
    secret_file: std::path::PathBuf,
}

impl AskPassGuard {
    fn create(secret: &str) -> CliResult<Self> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("secret");
        write_atomic_0600(&file, secret.as_bytes())?;
        Ok(Self {
            _temp_dir: dir,
            secret_file: file,
        })
    }
}

fn build_ssh_command(
    spec: &SshConnectionSpec,
    extra_args: &[String],
) -> CliResult<(Command, Option<AskPassGuard>)> {
    spec.validate()?;
    let mut cmd = Command::new("ssh");
    cmd.stdin(Stdio::null());
    cmd.arg("-p").arg(spec.port.to_string());
    cmd.arg("-o").arg("ConnectTimeout=15");
    cmd.arg("-o").arg("ServerAliveInterval=15");
    cmd.arg("-o").arg("ServerAliveCountMax=3");
    cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");

    let mut askpass_guard = None;
    match &spec.auth {
        SshAuthSpec::Agent => {
            cmd.arg("-o").arg("BatchMode=yes");
        }
        SshAuthSpec::Key {
            key_path,
            passphrase,
        } => {
            let expanded_key = expand_local_tilde(key_path, &BTreeMap::new());
            if !expanded_key.is_file() {
                return Err(CliError::invalid_input(format!(
                    "SSH private key file not found: {}",
                    expanded_key.display()
                ))
                .with_field("keyPath"));
            }
            cmd.arg("-i").arg(&expanded_key);
            cmd.arg("-o").arg("IdentitiesOnly=yes");
            if let Some(pp) = passphrase.as_deref().filter(|s| !s.is_empty()) {
                let guard = AskPassGuard::create(pp)?;
                let exe = std::env::current_exe().map_err(|e| {
                    CliError::unknown(format!("Failed to resolve current botseat binary: {e}"))
                })?;
                cmd.env("SSH_ASKPASS", exe);
                cmd.env("SSH_ASKPASS_REQUIRE", "force");
                cmd.env("DISPLAY", "botseat:0");
                cmd.env(INTERNAL_SSH_ASKPASS_ENV, &guard.secret_file);
                askpass_guard = Some(guard);
            } else {
                cmd.arg("-o").arg("BatchMode=yes");
            }
        }
        SshAuthSpec::Password { password } => {
            let guard = AskPassGuard::create(password)?;
            let exe = std::env::current_exe().map_err(|e| {
                CliError::unknown(format!("Failed to resolve current botseat binary: {e}"))
            })?;
            cmd.arg("-o")
                .arg("PreferredAuthentications=password,keyboard-interactive");
            cmd.arg("-o").arg("PubkeyAuthentication=no");
            cmd.arg("-o").arg("NumberOfPasswordPrompts=1");
            cmd.env("SSH_ASKPASS", exe);
            cmd.env("SSH_ASKPASS_REQUIRE", "force");
            cmd.env("DISPLAY", "botseat:0");
            cmd.env(INTERNAL_SSH_ASKPASS_ENV, &guard.secret_file);
            askpass_guard = Some(guard);
        }
    }

    for arg in extra_args {
        cmd.arg(arg);
    }
    cmd.arg(format!("{}@{}", spec.username.trim(), spec.host.trim()));
    Ok((cmd, askpass_guard))
}

/// Execute a remote shell command over SSH and return raw stdout bytes.
pub fn run_ssh_bytes(spec: &SshConnectionSpec, remote_cmd: &str) -> CliResult<Vec<u8>> {
    let (mut cmd, _guard) = build_ssh_command(spec, &[])?;
    cmd.arg(remote_cmd);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = cmd.output().map_err(|e| {
        CliError::unknown(format!(
            "Failed to launch system `ssh` client (ensure OpenSSH is installed): {e}"
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(classify_ssh_error(&stderr));
    }
    Ok(output.stdout)
}

/// Execute a remote shell command over SSH and return UTF-8 stdout text.
pub fn run_ssh_text(spec: &SshConnectionSpec, remote_cmd: &str) -> CliResult<String> {
    let bytes = run_ssh_bytes(spec, remote_cmd)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn classify_ssh_error(stderr: &str) -> CliError {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("too many authentication failures")
    {
        CliError::invalid_input(format!(
            "SSH authentication failed. Verify username, key, or password: {stderr}"
        ))
    } else if lower.contains("could not resolve hostname")
        || lower.contains("connection refused")
        || lower.contains("timed out")
        || lower.contains("no route to host")
    {
        CliError::unknown(format!("Unable to reach SSH host: {stderr}"))
    } else {
        CliError::unknown(format!("Remote SSH command failed: {stderr}"))
    }
}

/// Discover OutcomeGo Docker installations on a remote SSH host (strictly read-only).
pub fn discover_remote_instances(spec: &SshConnectionSpec) -> CliResult<DiscoverOutcomeGoResponse> {
    let custom_dir = spec.remote_dir.as_deref().map(str::trim).unwrap_or("");
    let custom_dir_q = shell_quote(custom_dir);

    let probe_script = format!(
        r#"sh -c '
CUSTOM_DIR="$1"
case "$CUSTOM_DIR" in
  "~") CUSTOM_DIR="$HOME" ;;
  "~/"*) CUSTOM_DIR="$HOME/${{CUSTOM_DIR#~/}}" ;;
esac
if ! command -v docker >/dev/null 2>&1; then
  echo "DOCKER_MISSING=1"
  exit 0
fi
if ! docker info >/dev/null 2>&1; then
  echo "DOCKER_UNAVAILABLE=1"
  exit 0
fi
echo "DOCKER_OK=1"
for d in "$CUSTOM_DIR" "$HOME/.botseat" "$HOME/.outcomego" "$HOME/outcomego" "${{XDG_CONFIG_HOME:-$HOME/.config}}/botseat" "${{XDG_CONFIG_HOME:-$HOME/.config}}/outcomego"; do
  [ -n "$d" ] && [ -d "$d" ] || continue
  HAS_COMPOSE=0
  IS_LEGACY=0
  for cf in "$d/docker-compose.yml" "$d/compose.yaml" "$d/compose.yml"; do
    if [ -f "$cf" ]; then
      HAS_COMPOSE=1
      if [ -r "$cf" ] && grep -Eq "(botseat|outcomego)_postgres" "$cf" 2>/dev/null; then
        IS_LEGACY=1
      fi
    fi
  done
  HAS_ENV=0
  HAS_AUTH=0
  VER=""
  PROJ=""
  if [ -f "$d/.env" ]; then
    HAS_ENV=1
    if [ -r "$d/.env" ]; then
      if grep -qE "^(OUTCOMEGO_AUTH_SECRET|BOTSEAT_AUTH_SECRET)=.+" "$d/.env" 2>/dev/null; then HAS_AUTH=1; fi
      VER=$(grep -E "^(OUTCOMEGO_VERSION|BOTSEAT_VERSION)=" "$d/.env" 2>/dev/null | head -n1 | cut -d= -f2- | tr -d "\"\047\r")
      PROJ=$(grep -E "^COMPOSE_PROJECT_NAME=" "$d/.env" 2>/dev/null | head -n1 | cut -d= -f2- | tr -d "\"\047\r")
    fi
  fi
  if [ -r "$d/installation.json" ]; then
    if [ -z "$PROJ" ]; then
      PROJ=$(grep -oE "\"projectName\"[[:space:]]*:[[:space:]]*\"[^\"]+\"" "$d/installation.json" 2>/dev/null | head -n1 | sed "s/.*:\"[[:space:]]*//;s/\"$//")
    fi
    if [ -z "$VER" ]; then
      VER=$(grep -oE "\"version\"[[:space:]]*:[[:space:]]*\"[^\"]+\"" "$d/installation.json" 2>/dev/null | head -n1 | sed "s/.*:\"[[:space:]]*//;s/\"$//")
    fi
  fi
  if [ "$HAS_COMPOSE" = "1" ] || [ "$HAS_ENV" = "1" ]; then
    echo "DIR|$d|$PROJ|$VER|$IS_LEGACY|$HAS_AUTH"
  fi
done
docker volume ls --format "VOL|{{{{.Name}}}}" 2>/dev/null || true
docker ps -a --format "CTR|{{{{.Names}}}}|{{{{.Label \"com.docker.compose.project\"}}}}|{{{{.Label \"com.docker.compose.service\"}}}}|{{{{.Label \"com.docker.compose.project.working_dir\"}}}}|{{{{.State}}}}" 2>/dev/null || true
for cid in $(docker ps -aq --filter "label=com.docker.compose.service=server" 2>/dev/null); do
  cproj=$(docker inspect -f "{{{{index .Config.Labels \"com.docker.compose.project\"}}}}" "$cid" 2>/dev/null)
  [ -n "$cproj" ] || continue
  cenv=$(docker inspect -f "{{{{range .Config.Env}}}}{{{{println .}}}}{{{{end}}}}" "$cid" 2>/dev/null)
  cver=$(printf "%s\n" "$cenv" | grep -E "^(OUTCOMEGO_VERSION|BOTSEAT_VERSION)=" | head -n1 | cut -d= -f2- | tr -d "\r")
  cauth=0
  if printf "%s\n" "$cenv" | grep -qE "^(OUTCOMEGO_AUTH_SECRET|BOTSEAT_AUTH_SECRET)=.+"; then cauth=1; fi
  echo "CENV|$cproj|$cver|$cauth"
done
' _ {custom_dir_q}"#
    );

    let stdout = run_ssh_text(spec, &probe_script)?;
    parse_probe_output(&stdout, SourceTransportKind::Ssh, Some(spec.host.trim()))
}

/// Shared parser for both local and remote discovery probe outputs.
pub fn parse_probe_output(
    stdout: &str,
    source_kind: SourceTransportKind,
    ssh_host: Option<&str>,
) -> CliResult<DiscoverOutcomeGoResponse> {
    let mut warnings = Vec::new();
    let mut all_volumes: Vec<String> = Vec::new();
    let mut dir_records: Vec<(String, String, Option<String>, bool, bool)> = Vec::new();
    let mut project_services: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    let mut project_working_dirs: BTreeMap<String, String> = BTreeMap::new();
    let mut project_cenv: BTreeMap<String, (Option<String>, bool)> = BTreeMap::new();

    for line in stdout.lines() {
        let line = line.trim();
        if line == "DOCKER_MISSING=1" {
            warnings.push("Docker CLI was not found on the source host.".to_owned());
            return Ok(DiscoverOutcomeGoResponse {
                schema_version: MIGRATE_DISCOVER_SCHEMA_VERSION,
                instances: Vec::new(),
                warnings,
            });
        }
        if line == "DOCKER_UNAVAILABLE=1" {
            warnings.push(
                "Docker daemon is not running or current user lacks Docker permissions on the source host."
                    .to_owned(),
            );
            return Ok(DiscoverOutcomeGoResponse {
                schema_version: MIGRATE_DISCOVER_SCHEMA_VERSION,
                instances: Vec::new(),
                warnings,
            });
        }
        if let Some(rest) = line.strip_prefix("VOL|") {
            let v = rest.trim();
            if !v.is_empty() {
                all_volumes.push(v.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("CTR|") {
            let parts: Vec<&str> = rest.split('|').collect();
            if parts.len() >= 5 {
                let proj = parts[1].trim();
                let svc = parts[2].trim();
                let wdir = parts[3].trim();
                let state = parts[4].trim();
                if !proj.is_empty() {
                    if !wdir.is_empty() {
                        project_working_dirs
                            .entry(proj.to_owned())
                            .or_insert_with(|| wdir.to_owned());
                    }
                    project_services
                        .entry(proj.to_owned())
                        .or_default()
                        .push((svc.to_owned(), state.eq_ignore_ascii_case("running")));
                }
            }
        } else if let Some(rest) = line.strip_prefix("CENV|") {
            let parts: Vec<&str> = rest.split('|').collect();
            if parts.len() >= 3 {
                let proj = parts[0].trim();
                let ver = parts[1].trim();
                let has_auth = parts[2].trim() == "1";
                if !proj.is_empty() {
                    let entry = project_cenv
                        .entry(proj.to_owned())
                        .or_insert_with(|| (None, false));
                    if entry.0.is_none() && !ver.is_empty() {
                        entry.0 = Some(ver.to_owned());
                    }
                    entry.1 |= has_auth;
                }
            }
        } else if let Some(rest) = line.strip_prefix("DIR|") {
            let parts: Vec<&str> = rest.split('|').collect();
            if parts.len() >= 5 {
                let dir = parts[0].trim().to_owned();
                let proj = parts[1].trim().to_owned();
                let ver = if parts[2].trim().is_empty() {
                    None
                } else {
                    Some(parts[2].trim().to_owned())
                };
                let is_legacy = parts[3].trim() == "1";
                let has_auth = parts[4].trim() == "1";
                dir_records.push((dir, proj, ver, is_legacy, has_auth));
            }
        }
    }

    // Identify every Compose project that owns a legacy `outcomego_postgres` or `botseat_postgres` volume.
    let mut legacy_projects: BTreeSet<String> = BTreeSet::new();
    for vol in &all_volumes {
        if let Some(proj) = legacy_postgres_volume_project(vol) {
            legacy_projects.insert(proj);
        }
    }

    let mut instances: Vec<DiscoveredOutcomeGoInstance> = Vec::new();
    let mut seen_projects: BTreeSet<String> = BTreeSet::new();

    let mut seen_dirs = BTreeSet::new();
    for (dir, raw_proj, ver, is_legacy, has_auth) in dir_records {
        // A custom path can also appear in the list of default directories.
        if !seen_dirs.insert((dir.clone(), raw_proj.clone())) {
            continue;
        }
        let proj = if !raw_proj.is_empty() {
            raw_proj
        } else if let Some((p, _)) = project_working_dirs.iter().find(|(_, wd)| *wd == &dir) {
            p.clone()
        } else {
            "botseat".to_owned()
        };
        let has_pg_vol = legacy_projects.contains(&proj)
            || all_volumes
                .iter()
                .any(|v| legacy_postgres_volume_project(v).as_deref() == Some(proj.as_str()));
        // Skip BotSeat v2 installations that only have `botseat_worker_pg` and no legacy compose/volume.
        if !is_legacy && !has_pg_vol {
            continue;
        }
        let matching_vols: Vec<String> = all_volumes
            .iter()
            .filter(|v| volume_matches_legacy_project(v, &proj))
            .cloned()
            .collect();
        let running_services: Vec<String> = project_services
            .get(&proj)
            .into_iter()
            .flatten()
            .filter_map(|(s, running)| if *running { Some(s.clone()) } else { None })
            .collect();
        let (cenv_ver, cenv_auth) = project_cenv.get(&proj).cloned().unwrap_or((None, false));
        let resolved_ver = ver.or(cenv_ver);
        let resolved_auth = has_auth || cenv_auth;

        seen_projects.insert(proj.clone());
        let id = match ssh_host {
            Some(h) => format!("ssh:{h}:{proj}:{dir}"),
            None => format!("local:{proj}:{dir}"),
        };
        let label = match ssh_host {
            Some(h) => format!("{proj} @ {h} ({dir})"),
            None => format!("{proj} ({dir})"),
        };
        instances.push(DiscoveredOutcomeGoInstance {
            id,
            source_kind,
            label,
            install_dir: Some(dir),
            compose_project: proj,
            version: resolved_ver,
            running: !running_services.is_empty(),
            running_services,
            volumes: matching_vols,
            has_postgres_volume: has_pg_vol,
            has_env_secrets: resolved_auth,
            ssh_host: ssh_host.map(ToOwned::to_owned),
        });
    }

    // Also surface any Docker Compose project that has a legacy `*_outcomego_postgres` /
    // `*_botseat_postgres` volume even if its directory is outside standard paths.
    for proj in legacy_projects {
        if seen_projects.contains(&proj) {
            continue;
        }
        let matching_vols: Vec<String> = all_volumes
            .iter()
            .filter(|v| volume_matches_legacy_project(v, &proj))
            .cloned()
            .collect();
        let running_services: Vec<String> = project_services
            .get(&proj)
            .into_iter()
            .flatten()
            .filter_map(|(s, running)| if *running { Some(s.clone()) } else { None })
            .collect();
        let working_dir = project_working_dirs.get(&proj).cloned();
        let (cenv_ver, cenv_auth) = project_cenv.get(&proj).cloned().unwrap_or((None, false));
        let id = match ssh_host {
            Some(h) => format!("ssh:{h}:{proj}"),
            None => format!("local:{proj}"),
        };
        let label = match (&working_dir, ssh_host) {
            (Some(wd), Some(h)) => format!("{proj} @ {h} ({wd})"),
            (None, Some(h)) => format!("{proj} @ {h} (Docker volumes)"),
            (Some(wd), None) => format!("{proj} ({wd})"),
            (None, None) => format!("{proj} (Docker volumes)"),
        };
        instances.push(DiscoveredOutcomeGoInstance {
            id,
            source_kind,
            label,
            install_dir: working_dir,
            compose_project: proj,
            version: cenv_ver,
            running: !running_services.is_empty(),
            running_services,
            volumes: matching_vols,
            has_postgres_volume: true,
            has_env_secrets: cenv_auth,
            ssh_host: ssh_host.map(ToOwned::to_owned),
        });
    }

    Ok(DiscoverOutcomeGoResponse {
        schema_version: MIGRATE_DISCOVER_SCHEMA_VERSION,
        instances,
        warnings,
    })
}

/// Active SSH local port forward (`127.0.0.1:<local_port> -> <remote_target_host>:<remote_target_port>`)
/// with automatic child termination and optional remote helper container cleanup on `Drop`.
pub struct SshPgTunnelGuard {
    pub local_port: u16,
    child: Child,
    _askpass_guard: Option<AskPassGuard>,
    spec: SshConnectionSpec,
    remote_cleanup_container: Option<String>,
}

impl Drop for SshPgTunnelGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(cname) = &self.remote_cleanup_container {
            let cmd = format!(
                "docker rm -f {} >/dev/null 2>&1 || true",
                shell_quote(cname)
            );
            let _ = run_ssh_text(&self.spec, &cmd);
        }
    }
}

/// Establish an SSH tunnel to the remote OutcomeGo PostgreSQL 17 instance:
/// - If a running `postgres` container exists on Linux and its IP is reachable from the remote host,
///   forwards directly to `<container_ip>:5432` (zero extra containers!).
/// - Otherwise starts a temporary `postgres:17-alpine` container bound strictly to remote
///   `127.0.0.1:<ephemeral_port>:5432` mounting the `botseat_postgres` volume and forwards to it.
pub fn open_remote_pg_tunnel(
    spec: &SshConnectionSpec,
    compose_project: &str,
    pg_volume: &str,
    pg_user: &str,
    pg_password: &str,
    pg_db: &str,
    on_stop: Option<&mut dyn FnMut()>,
) -> CliResult<SshPgTunnelGuard> {
    let local_port = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| CliError::unknown(format!("Failed to bind local tunnel port: {e}")))?
        .local_addr()?
        .port();

    let proj_q = shell_quote(compose_project);
    let vol_q = shell_quote(pg_volume);
    let tmp_name = format!(
        "botseat-og-pg-bridge-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let tmp_q = shell_quote(&tmp_name);
    let user_q = shell_quote(pg_user);
    let pass_q = shell_quote(pg_password);
    let db_q = shell_quote(pg_db);

    let allow_stop = on_stop.is_some();
    let setup_script = format!(
        r#"sh -c '
PROJ="$1"
VOL="$2"
TMP_CTR="$3"
PG_USER="$4"
PG_PASS="$5"
PG_DB="$6"
PG_CTR=$(docker ps --filter "label=com.docker.compose.project=$PROJ" --filter "label=com.docker.compose.service=postgres" --format "{{{{.Names}}}}") || exit 1
if [ -n "$PG_CTR" ]; then
  PUBLISHED=$(docker port "$PG_CTR" 5432/tcp 2>/dev/null | grep -E "^(127\.0\.0\.1|0\.0\.0\.0):[0-9]+$" | head -n1)
  if [ -n "$PUBLISHED" ]; then
    echo "TARGET|127.0.0.1|${{PUBLISHED##*:}}|"
    exit 0
  fi
  PG_IP=$(docker inspect -f "{{{{range .NetworkSettings.Networks}}}}{{{{.IPAddress}}}} {{{{end}}}}" "$PG_CTR" | awk "{{print \$1}}")
  if [ -n "$PG_IP" ] && [ "$(uname -s)" = "Linux" ]; then
    REACHABLE=0
    if command -v python3 >/dev/null 2>&1; then
      if python3 -c "import socket,sys; s=socket.create_connection((sys.argv[1],5432),1.5); s.close()" "$PG_IP" 2>/dev/null; then
        REACHABLE=1
      fi
    elif command -v nc >/dev/null 2>&1; then
      if nc -z -w 2 "$PG_IP" 5432 >/dev/null 2>&1; then
        REACHABLE=1
      fi
    fi
    if [ "$REACHABLE" = "1" ]; then
      echo "TARGET|$PG_IP|5432|"
      exit 0
    fi
  fi
fi
PG_IMG="postgres:17-alpine"
if [ -n "$PG_CTR" ]; then
  PG_IMG=$(docker inspect -f "{{{{.Config.Image}}}}" "$PG_CTR" 2>/dev/null || echo "postgres:17-alpine")
  if [ "{allow_stop}" != "true" ]; then
    echo "Source PostgreSQL is unreachable. Enable Pause source or publish a loopback port." >&2
    exit 1
  fi
  docker stop -t 15 "$PG_CTR" >/dev/null || exit 1
  echo "STOPPED|postgres"
  echo "Stopped source postgres. Restart manually if needed." >&2
fi
RPORT=$(python3 -c "import socket; s=socket.socket(); s.bind((\"127.0.0.1\",0)); print(s.getsockname()[1]); s.close()" 2>/dev/null || echo 15432)
docker run -d --rm --name "$TMP_CTR" -p "127.0.0.1:${{RPORT}}:5432" \
  -e "POSTGRES_USER=$PG_USER" -e "POSTGRES_PASSWORD=$PG_PASS" -e "POSTGRES_DB=$PG_DB" \
  -v "$VOL:/var/lib/postgresql/data" "$PG_IMG" >/dev/null || exit 1
for i in $(seq 1 30); do
  if docker exec "$TMP_CTR" pg_isready -U "$PG_USER" -d "$PG_DB" >/dev/null 2>&1; then
    echo "TARGET|127.0.0.1|${{RPORT}}|$TMP_CTR"
    exit 0
  fi
  sleep 1
done
docker rm -f "$TMP_CTR" >/dev/null 2>&1 || true
echo "ERROR|Temporary PG17 bridge did not become ready" >&2
exit 1
' _ {proj_q} {vol_q} {tmp_q} {user_q} {pass_q} {db_q}"#
    );

    let out = run_ssh_text(spec, &setup_script)?;
    if out.lines().any(|line| line == "STOPPED|postgres")
        && let Some(stopped) = on_stop
    {
        stopped();
    }
    let target_line = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("TARGET|"))
        .ok_or_else(|| {
            CliError::unknown(format!(
                "Failed to establish remote PostgreSQL bridge: {}",
                out.trim()
            ))
        })?;
    let parts: Vec<&str> = target_line.split('|').collect();
    if parts.len() < 3 {
        return Err(CliError::unknown(
            "Malformed remote PostgreSQL bridge response.",
        ));
    }
    let remote_host = parts[0].trim();
    let remote_port = parts[1].trim();
    let cleanup_ctr = parts
        .get(2)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let forward_arg = format!("127.0.0.1:{local_port}:{remote_host}:{remote_port}");
    let (mut cmd, askpass_guard) = build_ssh_command(
        spec,
        &[
            "-N".to_owned(),
            "-o".to_owned(),
            "ExitOnForwardFailure=yes".to_owned(),
            "-L".to_owned(),
            forward_arg,
        ],
    )?;
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if let Some(c) = &cleanup_ctr {
            let _ = run_ssh_text(
                spec,
                &format!("docker rm -f {} >/dev/null 2>&1 || true", shell_quote(c)),
            );
        }
        CliError::unknown(format!("Failed to start SSH tunnel: {e}"))
    })?;

    // Wait up to 15s for the local forwarded port to accept TCP connections.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            if let Some(c) = &cleanup_ctr {
                let _ = run_ssh_text(
                    spec,
                    &format!("docker rm -f {} >/dev/null 2>&1 || true", shell_quote(c)),
                );
            }
            return Err(CliError::unknown(format!(
                "SSH port-forward exited early with status {status}"
            )));
        }
        if std::net::TcpStream::connect(("127.0.0.1", local_port)).is_ok() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(c) = &cleanup_ctr {
                let _ = run_ssh_text(
                    spec,
                    &format!("docker rm -f {} >/dev/null 2>&1 || true", shell_quote(c)),
                );
            }
            return Err(CliError::unknown(
                "Timed out waiting for SSH PostgreSQL tunnel to open.",
            ));
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    Ok(SshPgTunnelGuard {
        local_port,
        child,
        _askpass_guard: askpass_guard,
        spec: spec.clone(),
        remote_cleanup_container: cleanup_ctr,
    })
}

/// Best-effort probe of approximate byte sizes for remote Docker volumes (or subdirectories) in a
/// single lightweight SSH call so `pull_files` can display accurate progress percentages.
pub fn probe_remote_volume_sizes(
    spec: &SshConnectionSpec,
    targets: &[(&str, Option<&str>)],
) -> BTreeMap<String, u64> {
    if targets.is_empty() {
        return BTreeMap::new();
    }
    let mut mount_args = String::new();
    let mut du_cmds = String::new();
    for (idx, (vol, sub)) in targets.iter().enumerate() {
        let mount_spec = format!("{vol}:/v{idx}:ro");
        mount_args.push_str(" -v ");
        mount_args.push_str(&shell_quote(&mount_spec));
        let target_path = match sub.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sp) => format!("/v{idx}/{}", sp.trim_start_matches('/')),
            None => format!("/v{idx}"),
        };
        let path_q = shell_quote(&target_path);
        du_cmds.push_str(&format!(
            "if [ -d {path_q} ]; then kb=$(du -sk {path_q} 2>/dev/null | awk '{{print $1}}'); echo \"SZ|{idx}|${{kb:-0}}\"; fi; "
        ));
    }
    let du_cmds_q = shell_quote(&du_cmds);
    let remote_cmd = format!(
        r#"sh -c '
IMG=""
for cand in alpine:3.22 alpine:latest postgres:17-alpine busybox:latest; do
  if docker image inspect "$cand" >/dev/null 2>&1; then IMG="$cand"; break; fi
done
if [ -z "$IMG" ]; then
  IMG=$(docker images --format "{{{{.Repository}}}}:{{{{.Tag}}}}" | grep -E "alpine|postgres" | head -n1)
fi
if [ -z "$IMG" ]; then exit 0; fi
docker run --rm{mount_args} --entrypoint sh "$IMG" -c {du_cmds_q}
'"#
    );
    let mut out_map = BTreeMap::new();
    if let Ok(text) = run_ssh_text(spec, &remote_cmd) {
        for line in text.lines() {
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

/// Stream a Docker volume (or subdirectory inside it) from the remote host over SSH as a tar.gz
/// archive and safely unpack it into `dst_dir`. Uses an already-cached local Alpine/Postgres image
/// on the remote host so zero external pulls are required.
pub fn pull_remote_volume_to_dir(
    spec: &SshConnectionSpec,
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
) -> CliResult<u64> {
    pull_remote_volume_to_dir_with_progress(spec, volume_name, sub_path, dst_dir, |_, _| {})
}

/// Same as `pull_remote_volume_to_dir`, invoking `on_progress(files_unpacked, bytes_unpacked)`
/// periodically as entries stream out of SSH.
pub fn pull_remote_volume_to_dir_with_progress<F: FnMut(u64, u64)>(
    spec: &SshConnectionSpec,
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
    on_progress: F,
) -> CliResult<u64> {
    let vol_q = shell_quote(volume_name);
    let sub_expr = match sub_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sp) => format!("/src/{}", sp.trim_start_matches('/')),
        None => "/src".to_owned(),
    };
    let sub_q = shell_quote(&sub_expr);

    let cmd = format!(
        r#"sh -c '
VOL="$1"
SUB="$2"
IMG=""
for cand in alpine:3.22 alpine:latest postgres:17-alpine busybox:latest; do
  if docker image inspect "$cand" >/dev/null 2>&1; then IMG="$cand"; break; fi
done
if [ -z "$IMG" ]; then
  IMG=$(docker images --format "{{{{.Repository}}}}:{{{{.Tag}}}}" | grep -E "alpine|postgres" | head -n1)
fi
if [ -z "$IMG" ]; then IMG="alpine:3.22"; fi
docker run --rm -v "$VOL:/src:ro" --entrypoint sh "$IMG" -c "if [ -d \"\$1\" ]; then tar -czf - -C \"\$1\" .; fi" _ "$SUB"
' _ {vol_q} {sub_q}"#
    );

    let (mut ssh_cmd, _guard) = build_ssh_command(spec, &[])?;
    ssh_cmd.arg(&cmd);
    ssh_cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = ssh_cmd.spawn().map_err(|e| {
        CliError::unknown(format!(
            "Failed to launch system `ssh` client (ensure OpenSSH is installed): {e}"
        ))
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CliError::unknown("Failed to capture SSH volume stream stdout"))?;
    let stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        use std::io::Read as _;
        let mut buf = String::new();
        if let Some(mut s) = stderr {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });

    let unpack_res = crate::migrate_source::unpack_tar_gz_reader_safely_with_progress(
        stdout,
        dst_dir,
        on_progress,
    );
    let status = child
        .wait()
        .map_err(|e| CliError::unknown(format!("Failed waiting for SSH volume stream: {e}")))?;
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        let trimmed = stderr_text.trim();
        if !trimmed.is_empty() {
            return Err(classify_ssh_error(trimmed));
        }
        return unpack_res.and_then(|_| {
            Err(CliError::unknown(format!(
                "Remote SSH volume pull for '{volume_name}' exited with status {status}"
            )))
        });
    }
    unpack_res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_probe_output_for_remote_and_local_outcomego_instances() {
        let sample = r#"
DOCKER_OK=1
DIR|/home/ubuntu/.botseat|botseat|0.9.4|1|1
DIR|/home/ubuntu/new-v2|botseat-v2|0.1.0|0|1
VOL|botseat_botseat_postgres
VOL|botseat_botseat_assets
VOL|botseat_botseat_workspace
VOL|botseat-v2_botseat_worker_pg
VOL|customog_botseat_postgres
CTR|botseat-server-1|botseat|server|/home/ubuntu/.botseat|running
CTR|botseat-postgres-1|botseat|postgres|/home/ubuntu/.botseat|running
CTR|customog-postgres-1|customog|postgres|/srv/custom-og|exited
"#;
        let resp = parse_probe_output(sample, SourceTransportKind::Ssh, Some("10.0.0.5")).unwrap();
        assert!(resp.warnings.is_empty());
        assert_eq!(resp.instances.len(), 2);

        let first = &resp.instances[0];
        assert_eq!(first.compose_project, "botseat");
        assert_eq!(first.install_dir.as_deref(), Some("/home/ubuntu/.botseat"));
        assert_eq!(first.version.as_deref(), Some("0.9.4"));
        assert!(first.running);
        assert!(first.has_postgres_volume);
        assert!(first.has_env_secrets);
        assert_eq!(first.ssh_host.as_deref(), Some("10.0.0.5"));

        let second = &resp.instances[1];
        assert_eq!(second.compose_project, "customog");
        assert_eq!(second.install_dir.as_deref(), Some("/srv/custom-og"));
        assert!(!second.running);
        assert!(second.has_postgres_volume);
    }

    #[test]
    fn validates_ssh_spec_rejecting_option_injection_and_missing_auth() {
        let bad_host = SshConnectionSpec {
            host: "-oProxyCommand=evil".to_owned(),
            port: 22,
            username: "ubuntu".to_owned(),
            auth: SshAuthSpec::Agent,
            remote_dir: None,
        };
        assert!(bad_host.validate().is_err());

        let empty_pw = SshConnectionSpec {
            host: "10.0.0.5".to_owned(),
            port: 22,
            username: "ubuntu".to_owned(),
            auth: SshAuthSpec::Password {
                password: String::new(),
            },
            remote_dir: None,
        };
        assert!(empty_pw.validate().is_err());
    }

    #[test]
    fn parses_outcomego_prefixed_volumes_and_container_env_fallback_skipping_v2() {
        let sample = r#"
DOCKER_OK=1
DIR|/home/ubuntu/.botseat|botseat|0.1.0-beta.7|0|1
DIR|/home/ubuntu/outcomego|||0|0
VOL|botseat_botseat_worker_pg
VOL|botseat_botseat_assets
VOL|outcomego_outcomego_postgres
VOL|outcomego_outcomego_assets
VOL|outcomego_outcomego_agent_data
VOL|outcomego_outcomego_computer_home
VOL|outcomego_outcomego_workspace
CTR|botseat-worker-1|botseat|worker|/home/ubuntu/.botseat|running
CTR|outcomego-server-1|outcomego|server|/home/ubuntu/outcomego|running
CTR|outcomego-postgres-1|outcomego|postgres|/home/ubuntu/outcomego|running
CENV|outcomego|0.10.2|1
"#;
        let resp =
            parse_probe_output(sample, SourceTransportKind::Ssh, Some("10.255.0.45")).unwrap();
        assert!(resp.warnings.is_empty());
        assert_eq!(resp.instances.len(), 1);

        let inst = &resp.instances[0];
        assert_eq!(inst.compose_project, "outcomego");
        assert_eq!(inst.install_dir.as_deref(), Some("/home/ubuntu/outcomego"));
        assert_eq!(inst.version.as_deref(), Some("0.10.2"));
        assert!(inst.running);
        assert!(inst.has_postgres_volume);
        assert!(inst.has_env_secrets);
        assert_eq!(inst.volumes.len(), 5);
    }

    #[test]
    fn build_ssh_command_rejects_missing_private_key_with_clear_error() {
        let spec = SshConnectionSpec {
            host: "10.255.0.45".to_owned(),
            port: 22,
            username: "ubuntu".to_owned(),
            auth: SshAuthSpec::Key {
                key_path: "~/.ssh/definitely_missing_botseat_test_key_99999".to_owned(),
                passphrase: None,
            },
            remote_dir: None,
        };
        let err = match build_ssh_command(&spec, &[]) {
            Err(e) => e,
            Ok(_) => panic!("expected missing private key to fail"),
        };
        assert!(err.message.contains("SSH private key file not found"));
        assert_eq!(err.field.as_deref(), Some("keyPath"));
    }
}
