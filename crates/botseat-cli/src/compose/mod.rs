//! Dual-container Compose orchestration (`worker` 60s + `computer` 30s; optional `caddy`),
//! Linux `nsdelegate` 75% `mem_limit`/`memswap_limit` closure, `botseat_worker_pg` legacy volume guard,
//! and YAML structural validation.

pub mod ports;
pub mod stats;

use std::collections::BTreeMap;

use yaml_rust2::{Yaml, YamlLoader};

use crate::config::env::{DbMode, ResolvedSpaceDb, SandboxProviderKind, read_env_file};
use crate::config::manifest::InstallationManifest;
use crate::config::paths::InstallationPaths;
use crate::engine::EngineProvider;
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandOutput, CommandRunner};

/// Core dual-container service names.
pub const CORE_SERVICES: &[&str] = &["worker", "computer"];
/// Legacy forbidden volume name (must never be mounted directly by new dual-container stack).
pub const FORBIDDEN_LEGACY_PG_VOLUME: &str = "botseat_postgres";
/// Fresh personal embedded PG17 named volume.
pub const FRESH_WORKER_PG_VOLUME: &str = "botseat_worker_pg";

/// Generate canonical BotSeat dual-container `compose.yaml` matching Spec 003 §2.3.1 & docs/cli-contract.md §5.
///
/// Key invariants:
/// - Strictly 2 default core services: `worker` (`stop_grace_period: 60s`) + `computer` (`stop_grace_period: 30s`)
/// - Optional on-demand profile only: `caddy` (`profiles: ["https"]`)
/// - `computer` sets `mem_limit` == `memswap_limit` (75% cap, disables swap) for Linux `nsdelegate` closure
/// - `BOTSEAT_API_PORT` (host) cleanly separated from `BOTSEAT_PORT` (container)
/// - Uses fresh `botseat_worker_pg` (NEVER `botseat_postgres`), dual-mounted `botseat_agent_data`,
///   writable `botseat_workspace:/workspace`, and writable `botseat_voice_models:/voice-models` on `worker`
///   (for dynamic on-demand `voice-local` runtime + models).
pub fn generate_dual_container_compose(image_prefix: &str) -> String {
    let prefix = image_prefix.trim_end_matches('/');
    format!(
        r#"services:
  worker:
    image: {prefix}/botseat-worker:${{BOTSEAT_VERSION:-latest}}
    restart: unless-stopped
    stop_grace_period: 60s
    ports:
      - "${{BOTSEAT_BIND_HOST:-127.0.0.1}}:${{BOTSEAT_API_PORT:-8787}}:${{BOTSEAT_PORT:-8787}}"
    environment:
      BOTSEAT_PORT: "${{BOTSEAT_PORT:-8787}}"
      BOTSEAT_RELEASE_VERSION: "${{BOTSEAT_VERSION:-0.1.0-beta.10}}"
      BOTSEAT_SERVER_KIND: "${{BOTSEAT_SERVER_KIND:-personal}}"
      BOTSEAT_DB_MODE: "${{BOTSEAT_DB_MODE:-embedded}}"
      DATABASE_URL: "${{DATABASE_URL:-}}"
      BOTSEAT_ACCESS_MODE: "${{BOTSEAT_ACCESS_MODE:-local}}"
      BOTSEAT_PUBLIC_URL: "${{BOTSEAT_PUBLIC_URL:-}}"
      BOTSEAT_PROXY_SECRET: "${{BOTSEAT_PROXY_SECRET:-}}"
      BOTSEAT_AUTH_SECRET: "${{BOTSEAT_AUTH_SECRET}}"
      BOTSEAT_CONTROL_TOKEN: "${{BOTSEAT_CONTROL_TOKEN}}"
      BOTSEAT_SESSION_SECRET: "${{BOTSEAT_SESSION_SECRET}}"
      BOTSEAT_ENCRYPTION_SECRET: "${{BOTSEAT_ENCRYPTION_SECRET}}"
      BOTSEAT_WORKER_CONCURRENCY: "${{BOTSEAT_WORKER_CONCURRENCY:-4}}"
      BOTSEAT_SANDBOX_PROVIDER: "${{BOTSEAT_SANDBOX_PROVIDER:-docker}}"
      BOTSEAT_COMPUTER_URL: "${{BOTSEAT_COMPUTER_URL:-}}"
      BOTSEAT_COMPUTER_CONTROL_TOKEN: "${{BOTSEAT_COMPUTER_CONTROL_TOKEN:-${{BOTSEAT_CONTROL_TOKEN}}}}"
      BOTSEAT_COMPUTER_NAME: "${{BOTSEAT_COMPUTER_NAME:-}}"
      BOTSEAT_COMPUTER_VIEWER_PORT_BASE: "${{BOTSEAT_COMPUTER_VIEWER_PORT_BASE:-}}"
      BOTSEAT_VOICE_MODELS_DIR: "/voice-models"
      BOTSEAT_VOICE_LOCAL_URL: "${{BOTSEAT_VOICE_LOCAL_URL:-}}"
      BOTSEAT_VOICE_LOCAL_TOKEN: "${{BOTSEAT_VOICE_LOCAL_TOKEN:-}}"
      BOTSEAT_UPDATE_CHANNEL: "${{BOTSEAT_UPDATE_CHANNEL:-stable}}"
      BOTSEAT_HUB_URL: "${{BOTSEAT_HUB_URL:-}}"
      BOTSEAT_ENTERPRISE_ID: "${{BOTSEAT_ENTERPRISE_ID:-}}"
      BOTSEAT_HUB_INSTANCE_TOKEN: "${{BOTSEAT_HUB_INSTANCE_TOKEN:-}}"
      HTTP_PROXY: "${{HTTP_PROXY:-}}"
      HTTPS_PROXY: "${{HTTPS_PROXY:-}}"
      NO_PROXY: "${{NO_PROXY:-127.0.0.1,localhost,::1,worker,computer}}"
    volumes:
      - botseat_worker_pg:/data/postgres
      - botseat_assets:/data/assets
      - botseat_agent_data:/data/agent-data
      - botseat_workspace:/workspace
      - botseat_voice_models:/voice-models
    healthcheck:
      test: ["CMD-SHELL", "curl -fsS http://127.0.0.1:${{BOTSEAT_PORT:-8787}}/api/v0/health || exit 1"]
      interval: 10s
      timeout: 5s
      retries: 12

  computer:
    image: {prefix}/botseat-computer:${{BOTSEAT_VERSION:-latest}}
    profiles: ["direct", "docker"]
    restart: unless-stopped
    stop_grace_period: 30s
    mem_limit: "${{BOTSEAT_COMPUTER_MEMORY_LIMIT:-4g}}"
    memswap_limit: "${{BOTSEAT_COMPUTER_MEMORY_LIMIT:-4g}}"
    ports:
      - "${{BOTSEAT_VIEWER_BIND_HOST:-127.0.0.1}}:${{BOTSEAT_VIEWER_PORT_START:-6200}}-${{BOTSEAT_VIEWER_PORT_END:-6299}}:6200-6299"
    environment:
      BOTSEAT_CONTROL_TOKEN: "${{BOTSEAT_CONTROL_TOKEN}}"
      BOTSEAT_WORKER_INTERNAL_URL: "${{BOTSEAT_WORKER_INTERNAL_URL:-http://worker:${{BOTSEAT_PORT:-8787}}}}"
      BOTSEAT_COMPUTER_MEMORY_LIMIT: "${{BOTSEAT_COMPUTER_MEMORY_LIMIT:-4g}}"
      DESKTOP_MEMORY_LIMIT: "${{DESKTOP_MEMORY_LIMIT:-2g}}"
      BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL: "${{BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL:-}}"
      BOTSEAT_COMPUTER_ID: "${{BOTSEAT_COMPUTER_ID:-}}"
      BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED: "${{BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED:-1}}"
      BOTSEAT_VIEWER_PUBLIC_PORT_BASE: "${{BOTSEAT_VIEWER_PUBLIC_PORT_BASE:-6200}}"
      BOTSEAT_APT_MIRROR: "${{BOTSEAT_APT_MIRROR:-}}"
      BOTSEAT_APT_SECURITY_MIRROR: "${{BOTSEAT_APT_SECURITY_MIRROR:-}}"
      BOTSEAT_APT_DISABLE_DEFAULT_SOURCES: "${{BOTSEAT_APT_DISABLE_DEFAULT_SOURCES:-}}"
      BOTSEAT_APT_ARCHIVE_CAP_MB: "${{BOTSEAT_APT_ARCHIVE_CAP_MB:-}}"
      BOTSEAT_PIP_INDEX_URL: "${{BOTSEAT_PIP_INDEX_URL:-}}"
      BOTSEAT_PIP_EXTRA_INDEX_URL: "${{BOTSEAT_PIP_EXTRA_INDEX_URL:-}}"
      BOTSEAT_PIP_TRUSTED_HOST: "${{BOTSEAT_PIP_TRUSTED_HOST:-}}"
      BOTSEAT_NPM_REGISTRY: "${{BOTSEAT_NPM_REGISTRY:-}}"
      HTTP_PROXY: "${{HTTP_PROXY:-}}"
      HTTPS_PROXY: "${{HTTPS_PROXY:-}}"
      NO_PROXY: "${{NO_PROXY:-127.0.0.1,localhost,::1,worker,computer}}"
    volumes:
      - botseat_agent_data:/home/box/sand-data
      - botseat_workspace:/workspace
      - botseat_computer_home:/home/box
      - botseat_computer_local:/usr/local
      - botseat_box_store:/var/lib/botseat-box
    healthcheck:
      test: ["CMD-SHELL", "curl -fsS http://127.0.0.1:8790/health || exit 1"]
      interval: 10s
      timeout: 5s
      retries: 12

  caddy:
    image: caddy:2-alpine
    profiles: ["https"]
    restart: unless-stopped
    ports:
      - "80:80"
      - "443:443"
    environment:
      BOTSEAT_PUBLIC_DOMAIN: "${{BOTSEAT_PUBLIC_DOMAIN:-}}"
      BOTSEAT_PORT: "${{BOTSEAT_PORT:-8787}}"
    volumes:
      - caddy_data:/data
      - caddy_config:/config
    depends_on:
      - worker

volumes:
  botseat_worker_pg:
  botseat_assets:
  botseat_agent_data:
  botseat_workspace:
  botseat_voice_models:
  botseat_computer_home:
  botseat_computer_local:
  botseat_box_store:
  caddy_data:
  caddy_config:
"#
    )
}

/// Generate `compose.local.yaml` overriding `computer` memory/swap/CPU limits (Linux `nsdelegate` closure).
pub fn generate_compose_local_yaml(computer_memory: &str, computer_cpu: Option<f64>) -> String {
    let mut out = format!(
        "services:\n  computer:\n    mem_limit: \"{computer_memory}\"\n    memswap_limit: \"{computer_memory}\"\n"
    );
    if let Some(cpus) = computer_cpu {
        out.push_str(&format!("    cpus: {cpus}\n"));
    }
    out
}

/// Structurally validate a downloaded or local `compose.yaml` before writing/applying.
/// Ensures dual-container core services (`worker` + `computer`), valid stop_grace_period,
/// `mem_limit`/`memswap_limit`, and forbids legacy `botseat_postgres` volume reuse.
pub fn validate_compose_yaml(yaml_text: &str) -> CliResult<()> {
    let docs = YamlLoader::load_from_str(yaml_text).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid compose.yaml syntax: {e}"),
        )
    })?;
    let doc = docs.first().ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "compose.yaml is empty",
        )
    })?;

    let services = doc["services"].as_hash().ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "compose.yaml missing top-level `services` mapping",
        )
    })?;

    if !services.contains_key(&Yaml::String("worker".to_owned())) {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "compose.yaml missing required core service `worker`",
        ));
    }

    // Reject legacy standalone `postgres` / `migrate` / `computer-memory-init` services.
    for forbidden in ["postgres", "migrate", "computer-memory-init"] {
        if services.contains_key(&Yaml::String(forbidden.to_owned())) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "compose.yaml contains deprecated service `{forbidden}`; supported topology allows `worker` + optional `computer`/`caddy`."
                ),
            ));
        }
    }

    // Reject deprecated `BOTSEAT_SPACE_MODE` or legacy `botseat_postgres` volume reuse.
    if yaml_text.contains("BOTSEAT_SPACE_MODE") {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "compose.yaml must not reference removed `BOTSEAT_SPACE_MODE`; use `BOTSEAT_SERVER_KIND`.",
        ));
    }

    if let Some(volumes) = doc["volumes"].as_hash()
        && volumes.contains_key(&Yaml::String(FORBIDDEN_LEGACY_PG_VOLUME.to_owned()))
    {
        return Err(CliError::new(
            DeployErrorCode::LegacyVolumeDetected,
            "compose.yaml must never mount legacy `botseat_postgres` volume directly; use fresh `botseat_worker_pg` and migrate via `botseat migrate export` / `botseat migrate import`.",
        ));
    }

    // Ensure `worker` stop_grace_period is 60s. `worker` is allowed to omit `depends_on: [computer]`
    // so non-Docker BYO sandbox modes (`none`, `local-vm`, cloud sandboxes) run single-container.
    let worker = &services[&Yaml::String("worker".to_owned())];
    if worker["stop_grace_period"].as_str() != Some("60s") {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "compose.yaml `worker.stop_grace_period` must be `60s`",
        ));
    }
    // When `computer` is defined in compose.yaml, continue validating its grace period and nsdelegate limits.
    if let Some(computer) = services.get(&Yaml::String("computer".to_owned())) {
        if computer["stop_grace_period"].as_str() != Some("30s") {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "compose.yaml `computer.stop_grace_period` must be `30s`",
            ));
        }
        if computer["mem_limit"].is_badvalue() || computer["memswap_limit"].is_badvalue() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "compose.yaml `computer` must set `mem_limit` and `memswap_limit` for Linux nsdelegate closure",
            ));
        }
    }

    Ok(())
}

/// Determine the list of expected active services from `.env`
/// (`BOTSEAT_SANDBOX_PROVIDER`, `COMPOSE_PROFILES`, and `BOTSEAT_ACCESS_MODE`).
pub fn expected_services(env: &BTreeMap<String, String>) -> Vec<String> {
    let sandbox_provider = env
        .get("BOTSEAT_SANDBOX_PROVIDER")
        .and_then(|v| SandboxProviderKind::parse(v))
        .unwrap_or(SandboxProviderKind::Docker);

    let mut services = vec!["worker".to_owned()];
    if sandbox_provider.requires_local_computer_container() {
        services.push("computer".to_owned());
    }

    let profiles_raw = env.get("COMPOSE_PROFILES").map(String::as_str).unwrap_or(
        if sandbox_provider.requires_local_computer_container() {
            "direct"
        } else {
            "worker-only"
        },
    );
    let profiles: Vec<&str> = profiles_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if profiles.contains(&"https")
        || env.get("BOTSEAT_ACCESS_MODE").map(String::as_str) == Some("https")
    {
        services.push("caddy".to_owned());
    }
    services
}

/// Active Compose project wrapper for a BotSeat installation.
#[derive(Debug, Clone)]
pub struct ComposeProject {
    pub paths: InstallationPaths,
    pub project_name: String,
}

impl ComposeProject {
    pub fn from_installation(paths: &InstallationPaths, manifest: &InstallationManifest) -> Self {
        Self {
            paths: paths.clone(),
            project_name: manifest.effective_project_name().to_owned(),
        }
    }

    pub fn new(paths: InstallationPaths, project_name: impl Into<String>) -> Self {
        Self {
            paths,
            project_name: project_name.into(),
        }
    }

    /// Collect compose files (`compose.yaml`, optional `compose.local.yaml`, optional image override).
    pub fn compose_files(&self) -> Vec<String> {
        let mut files = vec![self.paths.compose_file().display().to_string()];
        if self.paths.compose_local_file().is_file() {
            files.push(self.paths.compose_local_file().display().to_string());
        }
        // Check matching image override file if compose.yaml exists.
        if let Ok(bytes) = std::fs::read(self.paths.compose_file()) {
            let hash = botseat_core::sha256_hex(&bytes);
            let override_path = self.paths.compose_images_override(&hash[..12]);
            if override_path.is_file() {
                files.push(override_path.display().to_string());
            }
        }
        files
    }

    pub fn run_with_timeout(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        args: &[String],
        timeout: Option<std::time::Duration>,
    ) -> CliResult<CommandOutput> {
        let spec = provider
            .compose_command(&self.paths, &self.project_name, &self.compose_files(), args)
            .timeout(timeout);
        runner.run(&spec)
    }

    pub fn run(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        args: &[String],
    ) -> CliResult<CommandOutput> {
        self.run_with_timeout(provider, runner, args, None)
    }

    pub fn pull(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        extra_files: &[String],
    ) -> CliResult<CommandOutput> {
        let mut files = self.compose_files();
        files.extend(extra_files.iter().cloned());
        let spec = provider
            .compose_command(
                &self.paths,
                &self.project_name,
                &files,
                &["pull".to_owned()],
            )
            .timeout(Some(crate::process::TIMEOUT_COMPOSE_PULL));
        runner.run(&spec)
    }

    pub fn up(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
    ) -> CliResult<CommandOutput> {
        self.run_with_timeout(
            provider,
            runner,
            &[
                "up".to_owned(),
                "--detach".to_owned(),
                "--remove-orphans".to_owned(),
                "--wait".to_owned(),
                "--wait-timeout".to_owned(),
                "180".to_owned(),
            ],
            Some(crate::process::TIMEOUT_COMPOSE_UP_WAIT),
        )
    }

    pub fn stop(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        timeout_secs: u32,
    ) -> CliResult<CommandOutput> {
        let proc_timeout = if timeout_secs >= 60 {
            crate::process::TIMEOUT_COMPOSE_STOP_60
        } else {
            crate::process::TIMEOUT_COMPOSE_STOP_30
        };
        self.run_with_timeout(
            provider,
            runner,
            &["stop".to_owned(), "-t".to_owned(), timeout_secs.to_string()],
            Some(proc_timeout),
        )
    }

    pub fn stop_service(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        service: &str,
        timeout_secs: u32,
    ) -> CliResult<CommandOutput> {
        let proc_timeout = if timeout_secs >= 60 {
            crate::process::TIMEOUT_COMPOSE_STOP_60
        } else {
            crate::process::TIMEOUT_COMPOSE_STOP_30
        };
        self.run_with_timeout(
            provider,
            runner,
            &[
                "stop".to_owned(),
                "-t".to_owned(),
                timeout_secs.to_string(),
                service.to_owned(),
            ],
            Some(proc_timeout),
        )
    }

    pub fn down(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        remove_volumes: bool,
    ) -> CliResult<CommandOutput> {
        let mut args = vec!["down".to_owned(), "--remove-orphans".to_owned()];
        if remove_volumes {
            args.push("--volumes".to_owned());
        }
        self.run_with_timeout(
            provider,
            runner,
            &args,
            Some(crate::process::TIMEOUT_COMPOSE_DOWN),
        )
    }

    pub fn config_quiet(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        compose_override: Option<&str>,
    ) -> CliResult<CommandOutput> {
        let files = match compose_override {
            Some(path) => vec![path.to_owned()],
            None => self.compose_files(),
        };
        let spec = provider
            .compose_command(
                &self.paths,
                &self.project_name,
                &files,
                &["config".to_owned(), "--quiet".to_owned()],
            )
            .timeout(Some(crate::process::TIMEOUT_READONLY_PROBE));
        runner.run(&spec)
    }

    /// Guard: detect legacy `botseat_postgres` volume or legacy `_prisma_migrations` table
    /// before starting/upgrading embedded personal stacks.
    pub fn check_no_legacy_volume_conflict(
        &self,
        provider: &dyn EngineProvider,
        runner: &dyn CommandRunner,
        resolved: &ResolvedSpaceDb,
    ) -> CliResult<()> {
        if resolved.db_mode != DbMode::Embedded {
            return Ok(());
        }
        // Check compose.yaml itself first.
        if let Ok(raw) = std::fs::read_to_string(self.paths.compose_file())
            && raw.contains(FORBIDDEN_LEGACY_PG_VOLUME)
        {
            return Err(CliError::new(
                DeployErrorCode::LegacyVolumeDetected,
                "Detected forbidden legacy `botseat_postgres` volume in compose.yaml. Run `botseat migrate export --output ./botseat-migration` and `botseat migrate import --archive ./botseat-migration` into fresh `botseat_worker_pg`.",
            ));
        }
        // Check if Docker reports legacy volume attached to current project while fresh volume missing.
        let out = provider.run_docker(
            runner,
            &[
                "volume".to_owned(),
                "ls".to_owned(),
                "--format".to_owned(),
                "{{.Name}}".to_owned(),
            ],
        )?;
        if out.success() {
            let names: Vec<&str> = out.stdout.lines().map(str::trim).collect();
            let legacy_name = format!("{}_{}", self.project_name, FORBIDDEN_LEGACY_PG_VOLUME);
            let fresh_name = format!("{}_{}", self.project_name, FRESH_WORKER_PG_VOLUME);
            if (names.contains(&FORBIDDEN_LEGACY_PG_VOLUME)
                || names.contains(&legacy_name.as_str()))
                && !names.contains(&FRESH_WORKER_PG_VOLUME)
                && !names.contains(&fresh_name.as_str())
            {
                let env = read_env_file(&self.paths.env_file()).unwrap_or_default();
                if env.get("BOTSEAT_LEGACY_MIGRATED").map(String::as_str) != Some("1") {
                    return Err(CliError::new(
                        DeployErrorCode::LegacyVolumeDetected,
                        "Legacy `botseat_postgres` volume detected without `botseat_worker_pg`. Fail-Closed: export via `botseat migrate export --output ./botseat-migration` and import into fresh `botseat_worker_pg` via `botseat migrate import --archive ./botseat-migration`.",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_validates_dual_container_compose() {
        let yaml = generate_dual_container_compose("ghcr.io/jingyi0605");
        validate_compose_yaml(&yaml).unwrap();
        assert!(yaml.contains("stop_grace_period: 60s"));
        assert!(yaml.contains("stop_grace_period: 30s"));
        assert!(yaml.contains("profiles: [\"direct\", \"docker\"]"));
        assert!(yaml.contains("BOTSEAT_SANDBOX_PROVIDER:"));
        assert!(yaml.contains("BOTSEAT_COMPUTER_URL: \"${BOTSEAT_COMPUTER_URL:-}\""));
        assert!(yaml.contains(
            "BOTSEAT_COMPUTER_CONTROL_TOKEN: \"${BOTSEAT_COMPUTER_CONTROL_TOKEN:-${BOTSEAT_CONTROL_TOKEN}}\""
        ));
        assert!(yaml.contains(
            "BOTSEAT_WORKER_INTERNAL_URL: \"${BOTSEAT_WORKER_INTERNAL_URL:-http://worker:${BOTSEAT_PORT:-8787}}\""
        ));
        assert!(yaml.contains(
            "BOTSEAT_VIEWER_PUBLIC_PORT_BASE: \"${BOTSEAT_VIEWER_PUBLIC_PORT_BASE:-6200}\""
        ));
        assert!(yaml.contains(
            "BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL: \"${BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL:-}\""
        ));
        assert!(yaml.contains("BOTSEAT_COMPUTER_ID: \"${BOTSEAT_COMPUTER_ID:-}\""));
        assert!(yaml.contains(
            "BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED: \"${BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED:-1}\""
        ));
        assert!(!yaml.contains("depends_on:\n      - computer"));
        assert!(yaml.contains("botseat_worker_pg:/data/postgres"));
        assert!(yaml.contains("botseat_workspace:/workspace"));
        assert!(!yaml.contains("botseat_workspace:/workspace:ro"));
        assert!(yaml.contains("botseat_voice_models:/voice-models"));
        assert!(!yaml.contains("botseat_voice_models:/voice-models:ro"));
        assert!(!yaml.contains("botseat-voice-local"));
        assert!(yaml.contains("mem_limit:"));
        assert!(yaml.contains("memswap_limit:"));
        assert!(!yaml.contains("botseat_postgres"));
        assert!(!yaml.contains("BOTSEAT_SPACE_MODE"));
    }

    #[test]
    fn expected_services_decouples_computer_for_non_docker_sandboxes() {
        let empty = BTreeMap::new();
        assert_eq!(expected_services(&empty), vec!["worker", "computer"]);

        for provider in ["none", "local-vm", "wuying", "e2b", "daytona", "boat"] {
            let mut env = BTreeMap::new();
            env.insert("BOTSEAT_SANDBOX_PROVIDER".to_owned(), provider.to_owned());
            env.insert("COMPOSE_PROFILES".to_owned(), "worker-only".to_owned());
            assert_eq!(expected_services(&env), vec!["worker"]);

            env.insert(
                "COMPOSE_PROFILES".to_owned(),
                "worker-only,https".to_owned(),
            );
            assert_eq!(expected_services(&env), vec!["worker", "caddy"]);
        }
    }

    #[test]
    fn canonical_deploy_compose_yaml_is_valid() {
        let deploy_compose = include_str!("../../../../deploy/compose.yaml");
        validate_compose_yaml(deploy_compose).unwrap();
        assert!(deploy_compose.contains("botseat-worker:"));
        assert!(deploy_compose.contains("botseat-computer:"));
        assert!(!deploy_compose.contains("botseat-voice-local:"));
        assert!(deploy_compose.contains("BOTSEAT_RELEASE_VERSION:"));
    }

    #[test]
    fn rejects_legacy_services_and_legacy_volume() {
        let bad = generate_dual_container_compose("ghcr.io/jingyi0605")
            .replace("botseat_worker_pg", "botseat_postgres");
        let err = validate_compose_yaml(&bad).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::LegacyVolumeDetected);

        let bad_svc = format!(
            "{}\n  postgres:\n    image: postgres:17\n",
            generate_dual_container_compose("ghcr.io/jingyi0605")
                .split("\nvolumes:")
                .next()
                .unwrap()
        );
        assert!(validate_compose_yaml(&bad_svc).is_err());
    }
}
