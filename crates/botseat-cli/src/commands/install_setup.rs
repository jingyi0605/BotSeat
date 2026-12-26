//! Interactive `botseat install` & `botseat setup` commands (`FP-008`, `FP-015`):
//! - Default `install` downloads and verifies release Compose (`SHA256SUMS` + Sigstore) (P1-5)
//! - Preserves existing 4 secrets & restores prior configuration on failure (P1-4)
//! - Interactive wizard supports all 6 remote access modes, `--advanced`, `--no-setup`,
//!   restarting stack after `setup` changes, and waiting for `/api/v0/health` after `install` (P1-6).

use std::collections::BTreeMap;
use std::io::BufRead;
use std::time::Duration;

use crate::args::{InstallArgs, SetupArgs};
use crate::commands::CommandContext;
use crate::compose::ComposeProject;
use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::env::{
    REQUIRED_SECRET_KEYS, SandboxProviderKind, SpaceEnvResolver, apply_sandbox_provider_to_env,
    compose_profiles_for, generate_initial_env, read_env_file, resolved_sandbox_provider,
    write_env_file,
};
use crate::config::manifest::{
    DEFAULT_PROJECT_NAME, DEFAULT_REPOSITORY, InstallationManifest, validate_project_name,
};
use crate::control_api::ControlApiClient;
use crate::engine::managed::ensure_managed_engine_assets;
use crate::engine::{
    EngineState, default_memory_limits, default_worker_concurrency, detect_host_resources,
    native::{
        ensure_native_daemon_installed, ensure_native_postgres_ready, start_native_daemon,
        stop_native_daemon_only,
    },
    provider_for_kind, resolve_engine_provider_for_sandbox,
};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::release::assets::EngineAssetConfig;
use crate::release::image_pull::{
    DEFAULT_IMAGE_MIRRORS, select_fastest_image_prefix, write_compose_image_override,
};
use crate::release::verify::{sha256_hex, verify_compose_release};
use crate::release::{
    checksums_release_urls_with_base, compose_release_urls_with_base, download_with_fallback,
    signature_release_urls_with_base,
};

/// Supported 6 remote access modes (Spec 003 Requirement 9.1).
pub const VALID_ACCESS_MODES: &[&str] =
    &["local", "private", "tailscale", "https", "proxy", "http"];

/// Apply remote access mode settings to `.env`, enforcing loopback bind hosts and HTTPS public URL
/// for `https`, `proxy`, and `tailscale` modes.
pub fn apply_access_mode_to_env(
    env: &mut BTreeMap<String, String>,
    mode: &str,
    public_url: Option<&str>,
    public_domain: Option<&str>,
    enable_voice_local: bool,
) -> CliResult<()> {
    let m = mode.trim().to_ascii_lowercase();
    if !VALID_ACCESS_MODES.contains(&m.as_str()) {
        return Err(CliError::invalid_input(format!(
            "Unsupported access mode `{mode}`. Allowed: {}",
            VALID_ACCESS_MODES.join(", ")
        )));
    }

    env.insert("BOTSEAT_ACCESS_MODE".to_owned(), m.clone());

    let sandbox_provider = resolved_sandbox_provider(env);
    let mut enable_https = false;
    match m.as_str() {
        "local" => {
            env.insert("BOTSEAT_BIND_HOST".to_owned(), "127.0.0.1".to_owned());
            env.insert(
                "BOTSEAT_VIEWER_BIND_HOST".to_owned(),
                "127.0.0.1".to_owned(),
            );
            env.remove("BOTSEAT_PUBLIC_URL");
            env.remove("BOTSEAT_PUBLIC_DOMAIN");
        }
        "private" | "http" => {
            env.insert("BOTSEAT_BIND_HOST".to_owned(), "0.0.0.0".to_owned());
            env.insert("BOTSEAT_VIEWER_BIND_HOST".to_owned(), "0.0.0.0".to_owned());
            if let Some(u) = public_url {
                env.insert("BOTSEAT_PUBLIC_URL".to_owned(), u.to_owned());
            }
        }
        "https" | "proxy" | "tailscale" => {
            env.insert("BOTSEAT_BIND_HOST".to_owned(), "127.0.0.1".to_owned());
            env.insert(
                "BOTSEAT_VIEWER_BIND_HOST".to_owned(),
                "127.0.0.1".to_owned(),
            );
            if let Some(u) = public_url {
                if !u.starts_with("https://") {
                    return Err(CliError::invalid_input(format!(
                        "Access mode `{m}` requires an `https://` public URL (got `{u}`)."
                    )));
                }
                env.insert("BOTSEAT_PUBLIC_URL".to_owned(), u.to_owned());
            }
            if m == "https" {
                let domain = public_domain
                    .filter(|d| !d.trim().is_empty())
                    .ok_or_else(|| {
                        CliError::invalid_input(
                            "Access mode `https` (built-in Caddy) requires a public domain.",
                        )
                    })?;
                env.insert("BOTSEAT_PUBLIC_DOMAIN".to_owned(), domain.to_owned());
                if public_url.is_none() {
                    env.insert("BOTSEAT_PUBLIC_URL".to_owned(), format!("https://{domain}"));
                }
                enable_https = true;
            }
        }
        _ => {}
    }

    env.insert(
        "COMPOSE_PROFILES".to_owned(),
        compose_profiles_for(sandbox_provider, enable_https, enable_voice_local),
    );
    Ok(())
}

/// Interactive wizard answers collected from TTY / stdin lines.
#[derive(Debug, Default)]
struct WizardAnswers {
    access_mode: Option<String>,
    public_domain: Option<String>,
    public_url: Option<String>,
    api_port: Option<u16>,
    voice_local: bool,
}

fn read_wizard_answers(ctx: &CommandContext, advanced: bool) -> WizardAnswers {
    // Support scripted/TTY line-by-line wizard answers from stdin_data (in tests) or interactive TTY.
    let mut lines: Vec<String> = if let Some(raw) = &ctx.stdin_data {
        String::from_utf8_lossy(raw)
            .lines()
            .map(|l| l.trim().to_owned())
            .collect()
    } else if ctx.is_tty {
        let mut collected = Vec::new();
        let stdin = std::io::stdin();
        let mut lock = stdin.lock();
        let mut buf = String::new();
        eprintln!(
            "{}",
            ctx.language.text(
                "Select remote access mode [local/private/tailscale/https/proxy/http] (default: local):",
                "选择远程访问模式 [local/private/tailscale/https/proxy/http]（默认 local）："
            )
        );
        if lock.read_line(&mut buf).is_ok() {
            collected.push(buf.trim().to_owned());
        }
        if matches!(collected.first().map(String::as_str), Some("https")) {
            buf.clear();
            eprintln!(
                "{}",
                ctx.language.text(
                    "Enter public HTTPS domain (e.g. botseat.example.com):",
                    "请输入公网 HTTPS 域名（如 botseat.example.com）："
                )
            );
            if lock.read_line(&mut buf).is_ok() {
                collected.push(buf.trim().to_owned());
            }
        } else if matches!(
            collected.first().map(String::as_str),
            Some("proxy" | "http")
        ) {
            buf.clear();
            eprintln!(
                "{}",
                ctx.language
                    .text("Enter public URL:", "请输入公开访问地址：")
            );
            if lock.read_line(&mut buf).is_ok() {
                collected.push(buf.trim().to_owned());
            }
        }
        if advanced {
            buf.clear();
            eprintln!(
                "{}",
                ctx.language.text(
                    "API host port (default 8787):",
                    "宿主机 API 端口（默认 8787）："
                )
            );
            if lock.read_line(&mut buf).is_ok() {
                collected.push(buf.trim().to_owned());
            }
            buf.clear();
            eprintln!(
                "{}",
                ctx.language.text(
                    "Enable offline voice-local profile? [y/N]:",
                    "是否启用个人离线语音容器 voice-local？[y/N]："
                )
            );
            if lock.read_line(&mut buf).is_ok() {
                collected.push(buf.trim().to_owned());
            }
        }
        collected
    } else {
        Vec::new()
    };

    let mut ans = WizardAnswers::default();
    let mut iter = lines.drain(..);
    if let Some(mode) = iter.next().filter(|s| !s.is_empty()) {
        if mode == "https" {
            ans.public_domain = iter.next().filter(|s| !s.is_empty());
        } else if mode == "proxy" || mode == "http" {
            ans.public_url = iter.next().filter(|s| !s.is_empty());
        }
        ans.access_mode = Some(mode);
    }
    if advanced {
        if let Some(port_s) = iter.next().filter(|s| !s.is_empty()) {
            ans.api_port = port_s.parse::<u16>().ok();
        }
        if let Some(vl) = iter.next() {
            ans.voice_local =
                matches!(vl.to_ascii_lowercase().as_str(), "y" | "yes" | "1" | "true");
        }
    }
    ans
}

pub async fn run_install(ctx: &CommandContext, args: &InstallArgs) -> CliResult<String> {
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "install")?;

    let project_name = args.project_name.as_deref().unwrap_or(DEFAULT_PROJECT_NAME);
    validate_project_name(project_name)?;

    let version = args
        .version
        .clone()
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let repo = args
        .repository
        .as_deref()
        .or_else(|| {
            ctx.env
                .get("BOTSEAT_REPOSITORY")
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(DEFAULT_REPOSITORY);

    let prior_manifest = InstallationManifest::read_optional(&ctx.paths.manifest_file())?;
    let prior_env_bytes = std::fs::read(ctx.paths.env_file()).ok();
    let prior_compose_bytes = std::fs::read(ctx.paths.compose_file()).ok();
    let prior_manifest_bytes = std::fs::read(ctx.paths.manifest_file()).ok();
    let prior_env_map = read_env_file(&ctx.paths.env_file()).unwrap_or_default();

    // P1-6: Collect interactive wizard answers up front so a custom API port is forwarded
    // before the managed Lima VM configuration is written.
    let wizard_answers = if !args.no_setup {
        Some(read_wizard_answers(ctx, args.advanced))
    } else {
        None
    };

    let release_base_override = args
        .release_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            ctx.env
                .get("BOTSEAT_RELEASE_BASE_URL")
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let initial_api_port = args
        .api_port
        .or_else(|| wizard_answers.as_ref().and_then(|a| a.api_port))
        .or_else(|| {
            prior_env_map
                .get("BOTSEAT_API_PORT")
                .and_then(|s| s.parse::<u16>().ok())
        })
        .unwrap_or(8787);

    let sandbox_provider: SandboxProviderKind = args
        .sandbox
        .map(Into::into)
        .unwrap_or_else(|| resolved_sandbox_provider(&prior_env_map));

    let provider = resolve_engine_provider_for_sandbox(
        args.engine,
        sandbox_provider,
        prior_manifest.as_ref(),
        &ctx.paths,
        initial_api_port,
        ctx.runner.as_ref(),
    )?;
    if provider.kind().is_native() {
        provider.ensure_ready(ctx.runner.as_ref())?;
        let host = detect_host_resources(&ctx.paths.root);
        let concurrency = default_worker_concurrency(host.cpu_cores);
        let mut env_map = generate_initial_env(
            &version,
            initial_api_port,
            0,
            0,
            concurrency,
            sandbox_provider,
        );
        for (k, v) in &prior_env_map {
            let keep_secret = REQUIRED_SECRET_KEYS.contains(&k.as_str()) && v.trim().len() >= 32;
            let keep_extra = !env_map.contains_key(k)
                && k != "BOTSEAT_SPACE_MODE"
                && !matches!(
                    k.as_str(),
                    "BOTSEAT_COMPUTER_MEMORY_LIMIT" | "DESKTOP_MEMORY_LIMIT"
                );
            if keep_secret || keep_extra {
                env_map.insert(k.clone(), v.clone());
            }
        }
        for k in [
            "BOTSEAT_SERVER_KIND",
            "BOTSEAT_DB_MODE",
            "DATABASE_URL",
            "BOTSEAT_HUB_URL",
            "BOTSEAT_ENTERPRISE_ID",
            "BOTSEAT_HUB_INSTANCE_TOKEN",
        ] {
            if let Some(v) = ctx.env.get(k)
                && !v.trim().is_empty()
            {
                env_map.insert(k.to_owned(), v.trim().to_owned());
            }
        }
        env_map.insert(
            "BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT".to_owned(),
            ctx.paths.native_os_sandbox_root().display().to_string(),
        );
        if ctx
            .env
            .get("DATABASE_URL")
            .is_some_and(|v| !v.trim().is_empty())
            && ctx
                .env
                .get("BOTSEAT_DB_MODE")
                .is_none_or(|v| v.trim().is_empty())
        {
            env_map.remove("BOTSEAT_DB_MODE");
        }
        let resolved = SpaceEnvResolver::resolve(&ctx.env, &env_map)?;
        env_map.insert(
            "BOTSEAT_SERVER_KIND".to_owned(),
            resolved.server_kind.as_str().to_owned(),
        );
        env_map.insert(
            "BOTSEAT_DB_MODE".to_owned(),
            resolved.db_mode.as_str().to_owned(),
        );
        apply_sandbox_provider_to_env(&mut env_map, sandbox_provider);
        let force_daemon_dl = prior_manifest
            .as_ref()
            .is_some_and(|m| m.version != version);
        let native_res: CliResult<()> = async {
            let _ = ensure_native_daemon_installed(
                &ctx.paths,
                repo,
                &version,
                release_base_override,
                args.allow_unsigned,
                force_daemon_dl,
                &ctx.env,
            )
            .await?;
            let _ = ensure_native_postgres_ready(
                &ctx.paths,
                &mut env_map,
                &ctx.env,
                ctx.runner.as_ref(),
            )?;
            write_env_file(&ctx.paths.env_file(), &env_map)?;

            let mut manifest = prior_manifest.clone().unwrap_or_else(|| {
                InstallationManifest::new(
                    &version,
                    repo,
                    "native://local",
                    project_name,
                    provider.kind(),
                )
            });
            manifest.version = version.clone();
            manifest.updated_at = chrono::Utc::now().to_rfc3339();
            manifest.write(&ctx.paths.manifest_file())?;

            let _ = start_native_daemon(&ctx.paths, &env_map, &ctx.env)?;
            let _ = crate::commands::autostart::apply_native_autostart(ctx, true);

            let token = env_map
                .get("BOTSEAT_CONTROL_TOKEN")
                .cloned()
                .unwrap_or_default();
            let client = match &ctx.control_base_url_override {
                Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5))?,
                None => ControlApiClient::new(initial_api_port, token, Duration::from_secs(5))?,
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            loop {
                if let Ok(h) = client.health().await
                    && h.status.eq_ignore_ascii_case("ready")
                {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(CliError::new(
                        DeployErrorCode::HealthTimeout,
                        "Native BotSeat daemon started, but /api/v0/health did not become ready within 30s.",
                    ));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            Ok(())
        }
        .await;

        if let Err(err) = native_res {
            if let Some(b) = prior_env_bytes {
                let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
            }
            if let Some(b) = prior_manifest_bytes {
                let _ = write_atomic_0600(&ctx.paths.manifest_file(), &b);
            }
            return Err(err);
        }

        crate::update::agent::install_update_agent_service(
            &ctx.paths,
            &ctx.env,
            ctx.runner.as_ref(),
            ctx.manage_os_services,
        );
        return Ok(format!(
            "Installed BotSeat {version} natively (engine=native, sandbox={}, url=http://127.0.0.1:{initial_api_port}).",
            sandbox_provider.as_str()
        ));
    }

    if provider.kind().is_managed()
        && (ctx.runner.supports_detached_worker() || release_base_override.is_some())
        && provider
            .detect(ctx.runner.as_ref())
            .is_ok_and(|d| d.state == EngineState::NeedsSetup)
    {
        let asset_cfg = EngineAssetConfig::from_inputs(
            Some(repo),
            Some(&version),
            release_base_override,
            &ctx.env,
            args.allow_unsigned,
        );
        ensure_managed_engine_assets(provider.kind(), &ctx.paths, &asset_cfg).await?;
    }
    provider.ensure_ready(ctx.runner.as_ref())?;

    // P1-5: Always download & verify release Compose from compose_url or official GitHub release URLs.
    let compose_urls = match &args.compose_url {
        Some(u) => vec![u.clone()],
        None => compose_release_urls_with_base(repo, &version, release_base_override),
    };
    let compose_bytes = download_with_fallback(&compose_urls, Duration::from_secs(30)).await?;
    let sums = match &args.checksum_url {
        Some(cu) => String::from_utf8_lossy(
            &download_with_fallback(std::slice::from_ref(cu), Duration::from_secs(20)).await?,
        )
        .into_owned(),
        None if args.allow_unsigned && args.compose_url.is_some() => {
            format!("{}  compose.yaml\n", sha256_hex(&compose_bytes))
        }
        None => String::from_utf8_lossy(
            &download_with_fallback(
                &checksums_release_urls_with_base(repo, &version, release_base_override),
                Duration::from_secs(20),
            )
            .await?,
        )
        .into_owned(),
    };
    let sig = if args.allow_unsigned {
        None
    } else {
        let urls = match &args.signature_url {
            Some(su) => vec![su.clone()],
            None => signature_release_urls_with_base(repo, &version, release_base_override),
        };
        Some(download_with_fallback(&urls, Duration::from_secs(20)).await?)
    };
    verify_compose_release(
        &compose_bytes,
        &sums,
        sig.as_deref(),
        repo,
        &version,
        args.allow_unsigned,
    )?;
    let compose_yaml = String::from_utf8_lossy(&compose_bytes).into_owned();

    let host = detect_host_resources(&ctx.paths.root);
    let (comp_mem, desk_mem) = if sandbox_provider.requires_local_computer_container() {
        default_memory_limits(host.memory_bytes)
    } else {
        (0, 0)
    };
    let concurrency = default_worker_concurrency(host.cpu_cores);
    let mut env_map = generate_initial_env(
        &version,
        initial_api_port,
        comp_mem,
        desk_mem,
        concurrency,
        sandbox_provider,
    );

    // P1-4: Preserve existing 4 required secrets & existing settings if reinstalling.
    for (k, v) in &prior_env_map {
        let keep_secret = REQUIRED_SECRET_KEYS.contains(&k.as_str()) && v.trim().len() >= 32;
        let skip_computer_mem = !sandbox_provider.requires_local_computer_container()
            && matches!(
                k.as_str(),
                "BOTSEAT_COMPUTER_MEMORY_LIMIT" | "DESKTOP_MEMORY_LIMIT"
            );
        let keep_extra =
            !env_map.contains_key(k) && k != "BOTSEAT_SPACE_MODE" && !skip_computer_mem;
        if keep_secret || keep_extra {
            env_map.insert(k.clone(), v.clone());
        }
    }

    for k in [
        "BOTSEAT_SERVER_KIND",
        "BOTSEAT_DB_MODE",
        "DATABASE_URL",
        "BOTSEAT_HUB_URL",
        "BOTSEAT_ENTERPRISE_ID",
        "BOTSEAT_HUB_INSTANCE_TOKEN",
    ] {
        if let Some(v) = ctx.env.get(k)
            && !v.trim().is_empty()
        {
            env_map.insert(k.to_owned(), v.trim().to_owned());
        }
    }

    // P1-6: Apply interactive wizard answers collected earlier.
    if let Some(ans) = &wizard_answers {
        if let Some(port) = ans.api_port {
            env_map.insert("BOTSEAT_API_PORT".to_owned(), port.to_string());
        }
        if let Some(mode) = &ans.access_mode {
            apply_access_mode_to_env(
                &mut env_map,
                mode,
                ans.public_url.as_deref(),
                ans.public_domain.as_deref(),
                ans.voice_local,
            )?;
        }
    }

    let resolved = SpaceEnvResolver::resolve(&ctx.env, &env_map)?;
    env_map.insert(
        "BOTSEAT_SERVER_KIND".to_owned(),
        resolved.server_kind.as_str().to_owned(),
    );
    env_map.insert(
        "BOTSEAT_DB_MODE".to_owned(),
        resolved.db_mode.as_str().to_owned(),
    );
    apply_sandbox_provider_to_env(&mut env_map, sandbox_provider);

    let apply_res: CliResult<()> = async {
        ensure_dir_0700(&ctx.paths.root)?;
        write_atomic_0600(&ctx.paths.compose_file(), compose_yaml.as_bytes())?;
        write_env_file(&ctx.paths.env_file(), &env_map)?;

        let mut manifest = prior_manifest.clone().unwrap_or_else(|| {
            InstallationManifest::new(
                &version,
                repo,
                compose_urls[0].clone(),
                project_name,
                provider.kind(),
            )
        });
        manifest.version = version.clone();
        manifest.updated_at = chrono::Utc::now().to_rfc3339();
        manifest.write(&ctx.paths.manifest_file())?;

        let project = ComposeProject::from_installation(&ctx.paths, &manifest);
        project.check_no_legacy_volume_conflict(
            provider.as_ref(),
            ctx.runner.as_ref(),
            &resolved,
        )?;

        let mut auto_mirror_override: Option<std::path::PathBuf> = None;
        if let Some(prefix) = &args.image_prefix {
            let _ = write_compose_image_override(&ctx.paths, &compose_bytes, prefix, &version);
        } else if provider.kind().is_managed() && compose_yaml.contains("ghcr.io/jingyi0605") {
            let fastest =
                select_fastest_image_prefix(DEFAULT_IMAGE_MIRRORS, Duration::from_secs(3)).await;
            if fastest != DEFAULT_IMAGE_MIRRORS[0]
                && let Ok(ov) =
                    write_compose_image_override(&ctx.paths, &compose_bytes, &fastest, &version)
            {
                auto_mirror_override = Some(ov);
            }
        }

        let stack_label = if sandbox_provider.requires_local_computer_container() {
            "dual-container"
        } else {
            "single-container worker"
        };
        let mut pull = project.pull(provider.as_ref(), ctx.runner.as_ref(), &[])?;
        if !pull.success()
            && let Some(ov_path) = auto_mirror_override
        {
            // Fall back to canonical registry in compose.yaml if an auto-probed mirror rejects pulls.
            let _ = std::fs::remove_file(&ov_path);
            pull = project.pull(provider.as_ref(), ctx.runner.as_ref(), &[])?;
        }
        if !pull.success() {
            return Err(CliError::new(
                DeployErrorCode::ImagePullFailed,
                format!(
                    "Failed to pull {stack_label} images: {}",
                    pull.stderr.trim()
                ),
            ));
        }
        let up = project.up(provider.as_ref(), ctx.runner.as_ref())?;
        if !up.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!("Failed to start {stack_label} stack: {}", up.stderr.trim()),
            ));
        }

        // P1-6: Wait for `/api/v0/health` readiness after starting stack.
        let api_port: u16 = env_map
            .get("BOTSEAT_API_PORT")
            .and_then(|s| s.parse().ok())
            .unwrap_or(8787);
        let token = env_map
            .get("BOTSEAT_CONTROL_TOKEN")
            .cloned()
            .unwrap_or_default();
        let client = match &ctx.control_base_url_override {
            Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5))?,
            None => ControlApiClient::new(api_port, token, Duration::from_secs(5))?,
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(h) = client.health().await
                && h.status.eq_ignore_ascii_case("ready")
            {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(CliError::new(
                    DeployErrorCode::HealthTimeout,
                    "Timed out waiting for BotSeat /api/v0/health after install.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(())
    }
    .await;

    if let Err(err) = apply_res {
        // Restore previous configuration cleanly if reinstall failed.
        if let Some(b) = prior_env_bytes {
            let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
        }
        if let Some(b) = prior_compose_bytes {
            let _ = write_atomic_0600(&ctx.paths.compose_file(), &b);
        }
        if let Some(b) = prior_manifest_bytes {
            let _ = write_atomic_0600(&ctx.paths.manifest_file(), &b);
        }
        return Err(err);
    }

    crate::update::agent::install_update_agent_service(
        &ctx.paths,
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.manage_os_services,
    );

    Ok(format!(
        "Installed BotSeat {version} into {} (project `{project_name}`, engine `{}`, sandbox `{}`).",
        ctx.paths.root.display(),
        provider.kind().as_str(),
        sandbox_provider.as_str()
    ))
}

pub async fn run_setup(ctx: &CommandContext, args: &SetupArgs) -> CliResult<String> {
    if !ctx.paths.is_installed() {
        let install_args = InstallArgs {
            advanced: args.advanced,
            no_setup: false,
            sandbox: args.sandbox,
            ..Default::default()
        };
        return run_install(ctx, &install_args).await;
    }

    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "setup")?;

    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let prior_env_bytes = std::fs::read(ctx.paths.env_file()).ok();
    let mut env_map = read_env_file(&ctx.paths.env_file())?;

    if let Some(sandbox_arg) = args.sandbox {
        let sandbox_provider: SandboxProviderKind = sandbox_arg.into();
        apply_sandbox_provider_to_env(&mut env_map, sandbox_provider);
    }

    let ans = read_wizard_answers(ctx, args.advanced);
    let access_mode = ans
        .access_mode
        .or_else(|| ctx.env.get("BOTSEAT_SETUP_ACCESS_MODE").cloned())
        .or_else(|| env_map.get("BOTSEAT_ACCESS_MODE").cloned())
        .unwrap_or_else(|| "local".to_owned());
    let public_url = ans
        .public_url
        .as_deref()
        .or_else(|| ctx.env.get("BOTSEAT_SETUP_PUBLIC_URL").map(String::as_str));
    let public_domain = ans.public_domain.as_deref().or_else(|| {
        ctx.env
            .get("BOTSEAT_SETUP_PUBLIC_DOMAIN")
            .map(String::as_str)
    });
    let voice_local = ans.voice_local
        || ctx.env.get("BOTSEAT_SETUP_VOICE_LOCAL").map(String::as_str) == Some("1");
    if let Some(port) = ans.api_port {
        env_map.insert("BOTSEAT_API_PORT".to_owned(), port.to_string());
    }

    apply_access_mode_to_env(
        &mut env_map,
        &access_mode,
        public_url,
        public_domain,
        voice_local,
    )?;
    let _ = SpaceEnvResolver::resolve(&ctx.env, &env_map)?;
    write_env_file(&ctx.paths.env_file(), &env_map)?;

    // P1-6: Apply `.env` changes to running stack (native daemon restart OR Compose up), rolling back on failure.
    if manifest.engine.kind.is_native() {
        let apply_res: CliResult<()> = (|| {
            stop_native_daemon_only(&ctx.paths)?;
            let _ = ensure_native_postgres_ready(
                &ctx.paths,
                &mut env_map,
                &ctx.env,
                ctx.runner.as_ref(),
            )?;
            write_env_file(&ctx.paths.env_file(), &env_map)?;
            let _ = start_native_daemon(&ctx.paths, &env_map, &ctx.env)?;
            Ok(())
        })();
        if let Err(err) = apply_res {
            if let Some(b) = prior_env_bytes {
                let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
            }
            return Err(err);
        }
    } else {
        let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
        let project = ComposeProject::from_installation(&ctx.paths, &manifest);
        let up = project.up(provider.as_ref(), ctx.runner.as_ref())?;
        if !up.success() {
            if let Some(b) = prior_env_bytes {
                let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
            }
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!(
                    "Failed to apply updated setup configuration: {}",
                    up.stderr.trim()
                ),
            ));
        }
    }

    Ok(format!(
        "BotSeat setup updated and applied (accessMode={access_mode}, sandbox={}, profiles={}).",
        resolved_sandbox_provider(&env_map).as_str(),
        env_map
            .get("COMPOSE_PROFILES")
            .map(String::as_str)
            .unwrap_or("direct")
    ))
}
