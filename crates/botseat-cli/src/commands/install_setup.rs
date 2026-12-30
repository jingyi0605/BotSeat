//! Interactive `botseat install` & `botseat setup` commands (`FP-008`, `FP-015`):
//! - Default `install` downloads and verifies release Compose (`SHA256SUMS` + Sigstore) (P1-5)
//! - Preserves existing 4 secrets & restores prior configuration on failure (P1-4)
//! - Interactive wizard supports all 6 remote access modes, `--advanced`, `--no-setup`,
//!   restarting stack after `setup` changes, and waiting for `/api/v0/health` after `install` (P1-6).

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::Path;
use std::process::Command as StdCommand;
use std::time::Duration;

use crate::args::{InstallArgs, SetupArgs};
use crate::commands::CommandContext;
use crate::commands::install_report::{InstallReporter, InstallSummary, render_install_guidance};
use crate::compose::ComposeProject;
use crate::compose::ports::{
    DEFAULT_VIEWER_PORT_END, DEFAULT_VIEWER_PORT_START, is_port_free, validate_api_port,
};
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
use crate::i18n::Language;
use crate::release::assets::EngineAssetConfig;
use crate::release::image_pull::{
    DEFAULT_IMAGE_MIRRORS, select_fastest_image_prefix, write_compose_image_override,
};
use crate::release::verify::{sha256_hex, verify_compose_release};
use crate::release::{
    checksums_release_urls_with_base, compose_release_urls_with_base, download_with_fallback,
    signature_release_urls_with_base,
};

/// Supported access modes (`local` and `lan` for interactive HTTP setup, plus legacy/advanced
/// non-interactive modes kept for backward compatibility).
pub const VALID_ACCESS_MODES: &[&str] = &[
    "local",
    "lan",
    "private",
    "tailscale",
    "https",
    "proxy",
    "http",
];

/// Apply remote access mode settings to `.env`, enforcing loopback bind hosts and HTTPS public URL
/// for `https`, `proxy`, and `tailscale` modes.
///
/// In `lan`/`private`/`http` HTTP modes, `worker` listens on `0.0.0.0`, while `computer` viewer
/// ports stay bound to `127.0.0.1` because `worker` proxies VNC WebSockets over the internal
/// Docker network; this prevents unnecessary host `6200-6299` port conflicts.
pub fn apply_access_mode_to_env(
    env: &mut BTreeMap<String, String>,
    mode: &str,
    public_url: Option<&str>,
    public_domain: Option<&str>,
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
        "lan" | "private" | "http" => {
            env.insert("BOTSEAT_BIND_HOST".to_owned(), "0.0.0.0".to_owned());
            env.insert(
                "BOTSEAT_VIEWER_BIND_HOST".to_owned(),
                "127.0.0.1".to_owned(),
            );
            env.remove("BOTSEAT_PUBLIC_DOMAIN");
            if let Some(u) = public_url.map(str::trim).filter(|s| !s.is_empty()) {
                env.insert("BOTSEAT_PUBLIC_URL".to_owned(), u.to_owned());
            } else {
                env.remove("BOTSEAT_PUBLIC_URL");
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
        compose_profiles_for(sandbox_provider, enable_https),
    );
    Ok(())
}

/// Interactive wizard answers collected from TTY / stdin lines.
#[derive(Debug, Default)]
struct WizardAnswers {
    language: Option<Language>,
    access_mode: Option<String>,
    public_domain: Option<String>,
    public_url: Option<String>,
    api_port: Option<u16>,
}

/// Build an HTTP public URL from a selected IP/hostname and listen port.
pub fn format_http_public_url(host: &str, port: u16) -> String {
    let trimmed = host
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    // Strip any accidental `:port` suffix on IPv4/hostname while leaving bracketed IPv6 intact.
    let host_only = if trimmed.starts_with('[') {
        trimmed
            .split(']')
            .next()
            .map(|s| format!("{s}]"))
            .unwrap_or_else(|| trimmed.to_owned())
    } else if trimmed.parse::<IpAddr>().is_ok() {
        if trimmed.contains(':') {
            format!("[{trimmed}]")
        } else {
            trimmed.to_owned()
        }
    } else {
        trimmed.split(':').next().unwrap_or(trimmed).to_owned()
    };
    if port == 80 {
        format!("http://{host_only}")
    } else {
        format!("http://{host_only}:{port}")
    }
}

fn parse_language_choice(raw: &str) -> Language {
    match raw.trim().to_ascii_lowercase().as_str() {
        "2" | "zh" | "zh-cn" | "zh_cn" | "cn" | "chinese" => Language::ZhCn,
        _ => Language::En,
    }
}

fn parse_access_scope_choice(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "1" | "local" => Some("local"),
        "2" | "lan" | "private" | "http" => Some("lan"),
        _ => None,
    }
}

fn is_virtual_interface_name(iface: &str) -> bool {
    let lower = iface.trim().to_ascii_lowercase();
    lower == "lo"
        || lower.starts_with("lo")
        || lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("cni")
        || lower.starts_with("flannel")
        || lower.starts_with("podman")
        || lower.starts_with("kube")
        || lower.starts_with("calico")
        || lower.starts_with("cilium")
        || lower.starts_with("utun")
        || lower.starts_with("awdl")
        || lower.starts_with("llw")
        || lower.starts_with("bridge")
}

/// Detect non-loopback LAN IPv4 addresses on this machine, placing the primary outbound IP first
/// and filtering out Docker/container virtual bridge interfaces.
pub fn detect_lan_ipv4_candidates() -> Vec<String> {
    let mut ips: Vec<String> = Vec::new();
    let mut push_unique = |ip: Ipv4Addr| {
        if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() {
            return;
        }
        let s = ip.to_string();
        if !ips.contains(&s) {
            ips.push(s);
        }
    };

    for target in ["8.8.8.8:80", "1.1.1.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
            && sock.connect(target).is_ok()
            && let Ok(local) = sock.local_addr()
            && let IpAddr::V4(v4) = local.ip()
        {
            push_unique(v4);
            break;
        }
    }

    #[cfg(target_os = "linux")]
    if let Ok(out) = StdCommand::new("ip")
        .args(["-4", "-o", "addr", "show", "scope", "global"])
        .output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = line.split_whitespace();
            let _idx = parts.next();
            let Some(iface) = parts.next() else {
                continue;
            };
            if is_virtual_interface_name(iface) {
                continue;
            }
            let Some(inet_kw) = parts.next() else {
                continue;
            };
            if inet_kw != "inet" {
                continue;
            }
            if let Some(cidr) = parts.next()
                && let Some(ip_str) = cidr.split('/').next()
                && let Ok(v4) = ip_str.parse::<Ipv4Addr>()
            {
                push_unique(v4);
            }
        }
    }

    #[cfg(target_os = "macos")]
    if let Ok(out) = StdCommand::new("ifconfig").output()
        && out.status.success()
    {
        let mut current_iface = String::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if !line.starts_with('\t') && !line.starts_with(' ') {
                if let Some((name, _)) = line.split_once(':') {
                    current_iface = name.trim().to_owned();
                }
            } else if !is_virtual_interface_name(&current_iface) {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("inet ")
                    && let Some(ip_str) = rest.split_whitespace().next()
                    && let Ok(v4) = ip_str.parse::<Ipv4Addr>()
                {
                    push_unique(v4);
                }
            }
        }
    }

    ips
}

fn suggest_free_http_port(
    bind_host: &str,
    preferred: u16,
    allow_existing_port: Option<u16>,
    check_viewer_range: bool,
) -> u16 {
    let mut candidates = vec![preferred, 18787, 28787, 8788, 8789];
    candidates.extend(8791..=8899);
    for port in candidates {
        if check_viewer_range
            && validate_api_port(port, DEFAULT_VIEWER_PORT_START, DEFAULT_VIEWER_PORT_END).is_err()
        {
            continue;
        }
        if allow_existing_port == Some(port) || is_port_free(bind_host, port) {
            return port;
        }
    }
    preferred
}

fn prompt_line<R: BufRead, W: Write>(reader: &mut R, writer: &mut W, prompt: &str) -> String {
    let _ = write!(writer, "{prompt}");
    let _ = writer.flush();
    let mut buf = String::new();
    let _ = reader.read_line(&mut buf);
    buf.trim().to_owned()
}

fn parse_scripted_wizard_lines(mut lines: Vec<String>, advanced: bool) -> WizardAnswers {
    let mut ans = WizardAnswers::default();
    let mut iter = lines.drain(..);
    if let Some(raw_mode) = iter.next().filter(|s| !s.is_empty()) {
        let normalized = raw_mode.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "1" | "local" => {
                ans.access_mode = Some("local".to_owned());
                if let Some(port_s) = iter.next().filter(|s| !s.is_empty()) {
                    ans.api_port = port_s.parse::<u16>().ok();
                }
            }
            "2" | "lan" => {
                ans.access_mode = Some("lan".to_owned());
                let host = iter.next().filter(|s| !s.is_empty());
                let port = iter
                    .next()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.parse::<u16>().ok());
                ans.api_port = port;
                if let Some(h) = host {
                    ans.public_url = Some(format_http_public_url(&h, port.unwrap_or(8787)));
                }
            }
            "https" => {
                ans.public_domain = iter.next().filter(|s| !s.is_empty());
                ans.access_mode = Some("https".to_owned());
                if advanced && let Some(port_s) = iter.next().filter(|s| !s.is_empty()) {
                    ans.api_port = port_s.parse::<u16>().ok();
                }
            }
            "proxy" | "http" => {
                ans.public_url = iter.next().filter(|s| !s.is_empty());
                ans.access_mode = Some(normalized);
                if advanced && let Some(port_s) = iter.next().filter(|s| !s.is_empty()) {
                    ans.api_port = port_s.parse::<u16>().ok();
                }
            }
            other => {
                ans.access_mode = Some(other.to_owned());
                if advanced && let Some(port_s) = iter.next().filter(|s| !s.is_empty()) {
                    ans.api_port = port_s.parse::<u16>().ok();
                }
            }
        }
    }
    ans
}

#[allow(clippy::too_many_arguments)]
fn read_wizard_answers_from_io<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    initial_language: Language,
    ask_language: bool,
    lan_ips: &[String],
    default_port: u16,
    allow_existing_port: Option<u16>,
    check_viewer_range: bool,
) -> WizardAnswers {
    let mut ans = WizardAnswers::default();

    // Step 1: Language selection (default English; 2 = Simplified Chinese).
    let lang = if ask_language {
        let _ = writeln!(writer, "Select language / 选择语言:");
        let _ = writeln!(writer, "  1) English (default)");
        let _ = writeln!(writer, "  2) 简体中文");
        let choice = prompt_line(reader, writer, "Choice / 请选择 [1]: ");
        let picked = parse_language_choice(&choice);
        ans.language = Some(picked);
        let _ = writeln!(writer);
        picked
    } else {
        initial_language
    };

    // Step 2: Simplified access mode list (`local` / `lan`, HTTP only).
    let mode = loop {
        let _ = writeln!(
            writer,
            "{}",
            lang.text("Select access mode:", "请选择访问模式：")
        );
        let _ = writeln!(
            writer,
            "{}",
            lang.text(
                "  1) local - Local machine only (127.0.0.1, HTTP) [default]",
                "  1) local - 仅本机访问（127.0.0.1，HTTP）[默认]"
            )
        );
        let _ = writeln!(
            writer,
            "{}",
            lang.text(
                "  2) lan   - Local network / LAN (0.0.0.0, HTTP)",
                "  2) lan   - 局域网访问（0.0.0.0，HTTP）"
            )
        );
        let input = prompt_line(reader, writer, lang.text("Choice [1]: ", "请选择 [1]: "));
        if let Some(selected) = parse_access_scope_choice(&input) {
            break selected.to_owned();
        }
        let _ = writeln!(
            writer,
            "{}",
            lang.text(
                "Invalid choice. Please enter 1 (local) or 2 (lan).",
                "无效选项，请输入 1（local）或 2（lan）。"
            )
        );
    };
    let _ = writeln!(writer);

    // Step 3 (LAN only): Select LAN IP from detected list or enter custom IP/hostname.
    let selected_host = if mode == "lan" {
        let host = if !lan_ips.is_empty() {
            let custom_idx = lan_ips.len() + 1;
            loop {
                let _ = writeln!(
                    writer,
                    "{}",
                    lang.text("Select LAN IP address:", "请选择局域网 IP 地址：")
                );
                for (i, ip) in lan_ips.iter().enumerate() {
                    let suffix = if i == 0 {
                        lang.text(" [default]", " [默认]")
                    } else {
                        ""
                    };
                    let _ = writeln!(writer, "  {}) {ip}{suffix}", i + 1);
                }
                let _ = writeln!(
                    writer,
                    "  {}) {}",
                    custom_idx,
                    lang.text("Enter custom IP or hostname", "手动输入其他 IP 或主机名")
                );
                let input = prompt_line(reader, writer, lang.text("Choice [1]: ", "请选择 [1]: "));
                if input.is_empty() {
                    break lan_ips[0].clone();
                }
                if let Ok(idx) = input.parse::<usize>() {
                    if idx >= 1 && idx <= lan_ips.len() {
                        break lan_ips[idx - 1].clone();
                    }
                    if idx == custom_idx {
                        let custom = prompt_line(
                            reader,
                            writer,
                            lang.text("Enter IP address or hostname: ", "请输入 IP 地址或主机名："),
                        );
                        if !custom.is_empty() {
                            break custom;
                        }
                        continue;
                    }
                } else {
                    // Allow direct IP/hostname entry as a convenience.
                    break input;
                }
                let _ = writeln!(
                    writer,
                    "{}",
                    lang.text(
                        "Invalid choice. Please select a number from the list.",
                        "无效选项，请输入列表中的编号。"
                    )
                );
            }
        } else {
            loop {
                let custom = prompt_line(
                    reader,
                    writer,
                    lang.text(
                        "Enter LAN IP address or hostname: ",
                        "请输入局域网 IP 地址或主机名：",
                    ),
                );
                if !custom.is_empty() {
                    break custom;
                }
            }
        };
        let _ = writeln!(writer);
        Some(host)
    } else {
        None
    };

    // Step 4: HTTP port selection with automatic occupancy check & suggestion.
    let bind_host = if mode == "lan" {
        "0.0.0.0"
    } else {
        "127.0.0.1"
    };
    let suggested_port = suggest_free_http_port(
        bind_host,
        default_port,
        allow_existing_port,
        check_viewer_range,
    );
    if suggested_port != default_port {
        let _ = writeln!(
            writer,
            "{}",
            match lang {
                Language::En => format!(
                    "Port {default_port} is already in use; suggesting free port {suggested_port}."
                ),
                Language::ZhCn =>
                    format!("端口 {default_port} 已被占用，已自动推荐空闲端口 {suggested_port}。"),
            }
        );
    }
    let port = loop {
        let prompt = match lang {
            Language::En => format!("Enter HTTP port [{suggested_port}]: "),
            Language::ZhCn => format!("请输入 HTTP 监听端口 [{suggested_port}]: "),
        };
        let input = prompt_line(reader, writer, &prompt);
        let candidate = if input.is_empty() {
            suggested_port
        } else {
            match input.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    let _ = writeln!(
                        writer,
                        "{}",
                        lang.text(
                            "Invalid port. Please enter a number between 1 and 65535.",
                            "无效端口，请输入 1 到 65535 之间的数字。"
                        )
                    );
                    continue;
                }
            }
        };
        if check_viewer_range
            && validate_api_port(
                candidate,
                DEFAULT_VIEWER_PORT_START,
                DEFAULT_VIEWER_PORT_END,
            )
            .is_err()
        {
            let _ = writeln!(
                writer,
                "{}",
                match lang {
                    Language::En => format!(
                        "Port {candidate} overlaps internal viewer range ({DEFAULT_VIEWER_PORT_START}-{DEFAULT_VIEWER_PORT_END}); please choose another port."
                    ),
                    Language::ZhCn => format!(
                        "端口 {candidate} 与内部沙箱预览端口段（{DEFAULT_VIEWER_PORT_START}-{DEFAULT_VIEWER_PORT_END}）冲突，请更换其他端口。"
                    ),
                }
            );
            continue;
        }
        if allow_existing_port != Some(candidate) && !is_port_free(bind_host, candidate) {
            let _ = writeln!(
                writer,
                "{}",
                match lang {
                    Language::En => format!(
                        "Port {candidate} on {bind_host} is already in use; please choose another port."
                    ),
                    Language::ZhCn =>
                        format!("{bind_host}:{candidate} 端口已被占用，请更换其他端口。"),
                }
            );
            continue;
        }
        break candidate;
    };

    // Step 5: Auto-generate public URL & display summary.
    let display_url = if let Some(ref host) = selected_host {
        let url = format_http_public_url(host, port);
        ans.public_url = Some(url.clone());
        url
    } else {
        format_http_public_url("127.0.0.1", port)
    };
    let _ = writeln!(writer);
    let _ = writeln!(
        writer,
        "  {} {display_url}",
        lang.text("Access URL:", "访问地址：")
    );
    let _ = writeln!(
        writer,
        "  {}",
        lang.text(
            "Note: BotSeat listens over HTTP. For HTTPS access, configure nginx or Caddy in front as a reverse proxy.",
            "提示：BotSeat 默认使用 HTTP 监听；如需 HTTPS 访问，请在前端自行配置 nginx 或 Caddy 反向代理。"
        )
    );
    let _ = writeln!(writer);

    ans.access_mode = Some(mode);
    ans.api_port = Some(port);
    ans
}

fn read_wizard_answers(
    ctx: &CommandContext,
    advanced: bool,
    default_port: u16,
    allow_existing_port: Option<u16>,
    check_viewer_range: bool,
) -> WizardAnswers {
    if let Some(raw) = &ctx.stdin_data {
        let lines: Vec<String> = String::from_utf8_lossy(raw)
            .lines()
            .map(|l| l.trim().to_owned())
            .collect();
        return parse_scripted_wizard_lines(lines, advanced);
    }

    if ctx.is_tty {
        let ask_language =
            !ctx.env.contains_key("BOTSEAT_LANGUAGE") && ctx.language == Language::En;
        let lan_ips = detect_lan_ipv4_candidates();
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        let stderr = std::io::stderr();
        let mut writer = stderr.lock();
        return read_wizard_answers_from_io(
            &mut reader,
            &mut writer,
            ctx.language,
            ask_language,
            &lan_ips,
            default_port,
            allow_existing_port,
            check_viewer_range,
        );
    }

    WizardAnswers::default()
}

pub async fn run_install(ctx: &CommandContext, args: &InstallArgs) -> CliResult<String> {
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "install")?;

    let mut rep = InstallReporter::open(ctx);
    match run_install_inner(ctx, args, &mut rep).await {
        Ok(summary) => {
            rep.finish();
            Ok(render_install_guidance(rep.language(), &summary))
        }
        Err(err) => Err(rep.fail(err)),
    }
}

async fn run_install_inner(
    ctx: &CommandContext,
    args: &InstallArgs,
    rep: &mut InstallReporter,
) -> CliResult<InstallSummary> {
    let project_name = args.project_name.as_deref().unwrap_or(DEFAULT_PROJECT_NAME);
    validate_project_name(project_name)?;

    let version = match args.version.as_deref() {
        Some(v) => crate::release::normalize_version(v)?,
        None => env!("CARGO_PKG_VERSION").to_owned(),
    };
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

    let sandbox_provider: SandboxProviderKind = args
        .sandbox
        .map(Into::into)
        .unwrap_or_else(|| resolved_sandbox_provider(&prior_env_map));

    let prior_port = prior_env_map
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse::<u16>().ok());
    let default_wizard_port = args.api_port.or(prior_port).unwrap_or(8787);

    // P1-6: Collect interactive wizard answers up front so a custom API port is forwarded
    // before the managed Lima VM configuration is written.
    let wizard_answers = if !args.no_setup {
        Some(read_wizard_answers(
            ctx,
            args.advanced,
            default_wizard_port,
            prior_port,
            sandbox_provider.requires_local_computer_container(),
        ))
    } else {
        None
    };
    if let Some(lang) = wizard_answers.as_ref().and_then(|a| a.language) {
        rep.set_language(lang);
    }
    rep.detail(&format!(
        "target version {version}, repository {repo}, project {project_name}, sandbox {}, reinstall={}",
        sandbox_provider.as_str(),
        prior_manifest.is_some()
    ));
    if let Some(ans) = &wizard_answers {
        rep.detail(&format!(
            "wizard answers: access_mode={:?}, public_url={:?}, api_port={:?}",
            ans.access_mode, ans.public_url, ans.api_port
        ));
    }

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
        .or(prior_port)
        .unwrap_or(8787);

    rep.step("Checking the runtime engine…", "正在检查运行引擎…");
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
        rep.done(
            "Using the native engine (no containers)",
            "使用原生引擎运行（不依赖容器）",
        );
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
        rep.register_secrets(&env_map);
        if let Some(ans) = &wizard_answers {
            if let Some(lang) = ans.language {
                env_map.insert("BOTSEAT_LANGUAGE".to_owned(), lang.as_str().to_owned());
            }
            if let Some(port) = ans.api_port {
                env_map.insert("BOTSEAT_API_PORT".to_owned(), port.to_string());
            }
            if let Some(mode) = &ans.access_mode {
                apply_access_mode_to_env(
                    &mut env_map,
                    mode,
                    ans.public_url.as_deref(),
                    ans.public_domain.as_deref(),
                )?;
            }
        }
        let native_access_url = env_map
            .get("BOTSEAT_PUBLIC_URL")
            .cloned()
            .unwrap_or_else(|| format_http_public_url("127.0.0.1", initial_api_port));
        let force_daemon_dl = prior_manifest
            .as_ref()
            .is_some_and(|m| m.version != version);
        let native_res: CliResult<()> = async {
            rep.step(
                "Downloading and verifying the BotSeat daemon…",
                "正在下载并校验 BotSeat 守护进程…",
            );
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
            rep.done("BotSeat daemon ready", "BotSeat 守护进程已就绪");
            rep.step("Preparing the embedded database…", "正在准备内置数据库…");
            let _ = ensure_native_postgres_ready(
                &ctx.paths,
                &mut env_map,
                &ctx.env,
                ctx.runner.as_ref(),
            )
            .await?;
            rep.done("Embedded database ready", "内置数据库已就绪");
            write_env_file(&ctx.paths.env_file(), &env_map)?;
            rep.detail(&format!(
                "wrote {}",
                ctx.paths.env_file().display()
            ));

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

            rep.step("Starting BotSeat…", "正在启动 BotSeat…");
            let _ = start_native_daemon(&ctx.paths, &env_map, &ctx.env)?;
            if let Err(e) = crate::commands::autostart::apply_native_autostart(ctx, true) {
                rep.detail(&format!("autostart registration skipped: {}", e.message));
            }
            rep.step(
                "Waiting for the service health check (up to 30s)…",
                "正在等待服务健康检查通过（最长 30 秒）…",
            );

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
            rep.done("Service is healthy", "服务健康检查通过");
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

        let agent_outcome = crate::update::agent::install_update_agent_service(
            &ctx.paths,
            &ctx.env,
            ctx.runner.as_ref(),
            ctx.manage_os_services,
        );
        report_update_agent_install(rep, &agent_outcome);
        return Ok(InstallSummary {
            version,
            root: ctx.paths.root.clone(),
            engine: "native".to_owned(),
            sandbox: sandbox_provider.as_str().to_owned(),
            project: None,
            access_url: native_access_url,
            access_mode: env_map
                .get("BOTSEAT_ACCESS_MODE")
                .cloned()
                .unwrap_or_else(|| "local".to_owned()),
            api_port: env_map
                .get("BOTSEAT_API_PORT")
                .and_then(|s| s.parse().ok())
                .unwrap_or(initial_api_port),
            log_path: rep.log_path().map(Path::to_path_buf),
        });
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
        rep.step(
            "Downloading the managed container engine (first install only)…",
            "正在下载托管容器引擎（仅首次安装需要）…",
        );
        ensure_managed_engine_assets(provider.kind(), &ctx.paths, &asset_cfg).await?;
    }
    provider.ensure_ready(ctx.runner.as_ref())?;
    {
        let kind = provider.kind().as_str();
        rep.done(
            &format!("Container engine ready ({kind})"),
            &format!("容器引擎已就绪（{kind}）"),
        );
    }

    // P1-5: Always download & verify release Compose from compose_url or official GitHub release URLs.
    let compose_urls = match &args.compose_url {
        Some(u) => vec![u.clone()],
        None => compose_release_urls_with_base(repo, &version, release_base_override),
    };
    rep.step(
        &format!("Downloading the release manifest for v{version}…"),
        &format!("正在下载 v{version} 发布清单…"),
    );
    rep.detail(&format!("compose sources: {}", compose_urls.join(", ")));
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
    if args.allow_unsigned {
        rep.warn(
            "Release manifest checksum verified (signature check skipped: --allow-unsigned)",
            "发布清单校验和已校验（已按 --allow-unsigned 跳过签名校验）",
        );
    } else {
        rep.done(
            "Release manifest verified (SHA-256 + signature)",
            "发布清单校验通过（SHA-256 + 签名）",
        );
    }
    rep.detail(&format!(
        "compose.yaml sha256 {}",
        sha256_hex(&compose_bytes)
    ));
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
        if let Some(lang) = ans.language {
            env_map.insert("BOTSEAT_LANGUAGE".to_owned(), lang.as_str().to_owned());
        }
        if let Some(port) = ans.api_port {
            env_map.insert("BOTSEAT_API_PORT".to_owned(), port.to_string());
        }
        if let Some(mode) = &ans.access_mode {
            apply_access_mode_to_env(
                &mut env_map,
                mode,
                ans.public_url.as_deref(),
                ans.public_domain.as_deref(),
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
    rep.register_secrets(&env_map);
    rep.detail(&format!(
        "host resources: cpu_cores={}, memory_bytes={}, worker_concurrency={concurrency}",
        host.cpu_cores, host.memory_bytes
    ));

    let apply_res: CliResult<()> = async {
        ensure_dir_0700(&ctx.paths.root)?;
        write_atomic_0600(&ctx.paths.compose_file(), compose_yaml.as_bytes())?;
        write_env_file(&ctx.paths.env_file(), &env_map)?;
        rep.done(
            &format!("Configuration written to {}", ctx.paths.root.display()),
            &format!("配置已写入 {}", ctx.paths.root.display()),
        );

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
            rep.detail(&format!("image prefix override: {prefix}"));
            let _ = write_compose_image_override(&ctx.paths, &compose_bytes, prefix, &version);
        } else if provider.kind().is_managed() && compose_yaml.contains("ghcr.io/jingyi0605") {
            let fastest =
                select_fastest_image_prefix(DEFAULT_IMAGE_MIRRORS, Duration::from_secs(3)).await;
            if fastest != DEFAULT_IMAGE_MIRRORS[0]
                && let Ok(ov) =
                    write_compose_image_override(&ctx.paths, &compose_bytes, &fastest, &version)
            {
                rep.detail(&format!("auto-selected image mirror: {fastest}"));
                auto_mirror_override = Some(ov);
            }
        }

        let stack_label = if sandbox_provider.requires_local_computer_container() {
            "dual-container"
        } else {
            "single-container worker"
        };
        rep.step(
            "Pulling container images (first install can take several minutes)…",
            "正在拉取容器镜像（首次安装可能需要数分钟）…",
        );
        let mut pull = project.pull(provider.as_ref(), ctx.runner.as_ref(), &[])?;
        rep.command_output("compose pull", &pull);
        if !pull.success()
            && let Some(ov_path) = auto_mirror_override
        {
            // Fall back to canonical registry in compose.yaml if an auto-probed mirror rejects pulls.
            rep.warn(
                "Mirror pull failed; retrying from the official registry…",
                "镜像加速源拉取失败，正在改用官方镜像仓库重试…",
            );
            let _ = std::fs::remove_file(&ov_path);
            pull = project.pull(provider.as_ref(), ctx.runner.as_ref(), &[])?;
            rep.command_output("compose pull (official registry)", &pull);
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
        rep.done("Container images pulled", "容器镜像拉取完成");
        rep.step("Starting service containers…", "正在启动服务容器…");
        let up = project.up(provider.as_ref(), ctx.runner.as_ref())?;
        rep.command_output("compose up", &up);
        if !up.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!("Failed to start {stack_label} stack: {}", up.stderr.trim()),
            ));
        }

        rep.done("Containers started", "服务容器已启动");
        rep.step(
            "Waiting for the service health check (up to 30s)…",
            "正在等待服务健康检查通过（最长 30 秒）…",
        );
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
        rep.done("Service is healthy", "服务健康检查通过");
        Ok(())
    }
    .await;

    if let Err(err) = apply_res {
        rep.detail("restoring previous configuration after failure");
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

    let agent_outcome = crate::update::agent::install_update_agent_service(
        &ctx.paths,
        &ctx.env,
        ctx.runner.as_ref(),
        ctx.manage_os_services,
    );
    report_update_agent_install(rep, &agent_outcome);

    let effective_port: u16 = env_map
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(initial_api_port);
    let access_url = env_map
        .get("BOTSEAT_PUBLIC_URL")
        .cloned()
        .unwrap_or_else(|| format_http_public_url("127.0.0.1", effective_port));

    Ok(InstallSummary {
        version,
        root: ctx.paths.root.clone(),
        engine: provider.kind().as_str().to_owned(),
        sandbox: sandbox_provider.as_str().to_owned(),
        project: Some(project_name.to_owned()),
        access_url,
        access_mode: env_map
            .get("BOTSEAT_ACCESS_MODE")
            .cloned()
            .unwrap_or_else(|| "local".to_owned()),
        api_port: effective_port,
        log_path: rep.log_path().map(Path::to_path_buf),
    })
}

fn report_update_agent_install(
    rep: &mut InstallReporter,
    outcome: &crate::update::agent::UpdateAgentInstallOutcome,
) {
    use crate::update::agent::UpdateAgentInstallOutcome;
    match outcome {
        UpdateAgentInstallOutcome::Skipped => {}
        UpdateAgentInstallOutcome::Installed { backend } => {
            rep.detail(&format!("update agent service registered ({backend})"));
        }
        UpdateAgentInstallOutcome::FallbackDetached { reason } => {
            rep.detail(&format!(
                "update agent OS service registration failed ({reason}); started detached fallback"
            ));
            rep.warn(
                "Background update agent started in detached mode (OS service registration failed); after a reboot, run `botseat start` to re-enable in-app updates.",
                "后台更新代理已以独立进程方式启动（系统服务注册失败）；主机重启后请运行 `botseat start` 以恢复应用内更新。",
            );
        }
        UpdateAgentInstallOutcome::Failed { reason } => {
            rep.detail(&format!("update agent failed to start ({reason})"));
            rep.warn(
                "Background update agent could not be started; run `botseat start` on the server to enable updates from the app.",
                "后台更新代理未能启动；请在服务器上运行 `botseat start` 以启用应用内更新。",
            );
        }
    }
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

    let current_port = env_map
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse::<u16>().ok());
    let ans = read_wizard_answers(
        ctx,
        args.advanced,
        current_port.unwrap_or(8787),
        current_port,
        resolved_sandbox_provider(&env_map).requires_local_computer_container(),
    );
    if let Some(lang) = ans.language {
        env_map.insert("BOTSEAT_LANGUAGE".to_owned(), lang.as_str().to_owned());
    }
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
    if let Some(port) = ans.api_port {
        env_map.insert("BOTSEAT_API_PORT".to_owned(), port.to_string());
    }

    apply_access_mode_to_env(&mut env_map, &access_mode, public_url, public_domain)?;
    let _ = SpaceEnvResolver::resolve(&ctx.env, &env_map)?;
    write_env_file(&ctx.paths.env_file(), &env_map)?;

    // P1-6: Apply `.env` changes to running stack (native daemon restart OR Compose up), rolling back on failure.
    if manifest.engine.kind.is_native() {
        let apply_res: CliResult<()> = async {
            stop_native_daemon_only(&ctx.paths)?;
            let _ = ensure_native_postgres_ready(
                &ctx.paths,
                &mut env_map,
                &ctx.env,
                ctx.runner.as_ref(),
            )
            .await?;
            write_env_file(&ctx.paths.env_file(), &env_map)?;
            let _ = start_native_daemon(&ctx.paths, &env_map, &ctx.env)?;
            Ok(())
        }
        .await;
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

    let final_port: u16 = env_map
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let final_url = env_map
        .get("BOTSEAT_PUBLIC_URL")
        .cloned()
        .unwrap_or_else(|| format_http_public_url("127.0.0.1", final_port));

    Ok(format!(
        "BotSeat setup updated and applied (accessMode={access_mode}, sandbox={}, profiles={}, url={final_url}).",
        resolved_sandbox_provider(&env_map).as_str(),
        env_map
            .get("COMPOSE_PROFILES")
            .map(String::as_str)
            .unwrap_or("direct")
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn format_http_public_url_handles_ipv4_ipv6_port_80_and_scheme_cleanup() {
        assert_eq!(
            format_http_public_url("10.255.0.45", 18787),
            "http://10.255.0.45:18787"
        );
        assert_eq!(
            format_http_public_url("http://10.255.0.45:9999/", 18787),
            "http://10.255.0.45:18787"
        );
        assert_eq!(
            format_http_public_url("10.255.0.45", 80),
            "http://10.255.0.45"
        );
        assert_eq!(format_http_public_url("::1", 8787), "http://[::1]:8787");
    }

    #[test]
    fn lan_mode_binds_api_to_all_interfaces_and_keeps_viewer_loopback() {
        let mut env = BTreeMap::new();
        apply_access_mode_to_env(&mut env, "lan", Some("http://10.255.0.45:18787"), None).unwrap();
        assert_eq!(env["BOTSEAT_ACCESS_MODE"], "lan");
        assert_eq!(env["BOTSEAT_BIND_HOST"], "0.0.0.0");
        assert_eq!(env["BOTSEAT_VIEWER_BIND_HOST"], "127.0.0.1");
        assert_eq!(env["BOTSEAT_PUBLIC_URL"], "http://10.255.0.45:18787");
        assert_eq!(env["COMPOSE_PROFILES"], "direct");
        assert!(!env.contains_key("BOTSEAT_PUBLIC_DOMAIN"));
    }

    #[test]
    fn interactive_wizard_selects_chinese_lan_ip_port_and_auto_generates_public_url() {
        // Choose: 2 (简体中文), 2 (lan), 1 (10.255.0.45), 18787 (port).
        let input = b"2\n2\n1\n18787\n";
        let mut reader = Cursor::new(&input[..]);
        let mut out = Vec::new();
        let lan_ips = vec!["10.255.0.45".to_owned(), "192.168.1.20".to_owned()];

        let ans = read_wizard_answers_from_io(
            &mut reader,
            &mut out,
            Language::En,
            true,
            &lan_ips,
            8787,
            Some(18787),
            true,
        );
        let text = String::from_utf8(out).unwrap();

        assert_eq!(ans.language, Some(Language::ZhCn));
        assert_eq!(ans.access_mode.as_deref(), Some("lan"));
        assert_eq!(ans.api_port, Some(18787));
        assert_eq!(ans.public_url.as_deref(), Some("http://10.255.0.45:18787"));
        assert!(text.contains("Select language / 选择语言:"));
        assert!(text.contains("请选择访问模式："));
        assert!(text.contains("请选择局域网 IP 地址："));
        assert!(text.contains("访问地址： http://10.255.0.45:18787"));
        assert!(text.contains("nginx 或 Caddy"));
    }

    #[test]
    fn interactive_wizard_defaults_to_english_local_and_rejects_viewer_range_port() {
        // Default language (Enter -> En), default mode (Enter -> local), invalid 6250 then valid 18789.
        let input = b"\n\n6250\n18789\n";
        let mut reader = Cursor::new(&input[..]);
        let mut out = Vec::new();

        let ans = read_wizard_answers_from_io(
            &mut reader,
            &mut out,
            Language::En,
            true,
            &["10.255.0.45".to_owned()],
            8787,
            Some(18789),
            true,
        );
        let text = String::from_utf8(out).unwrap();

        assert_eq!(ans.language, Some(Language::En));
        assert_eq!(ans.access_mode.as_deref(), Some("local"));
        assert_eq!(ans.api_port, Some(18789));
        assert!(ans.public_url.is_none());
        assert!(text.contains("overlaps internal viewer range"));
        assert!(text.contains("Access URL: http://127.0.0.1:18789"));
    }

    #[test]
    fn interactive_wizard_supports_custom_lan_host_option() {
        // Skip language (already chosen in install.sh), choose 2 (lan), choose 2 (custom host),
        // enter custom host, enter custom port.
        let input = b"2\n2\n192.168.50.8\n18788\n";
        let mut reader = Cursor::new(&input[..]);
        let mut out = Vec::new();

        let ans = read_wizard_answers_from_io(
            &mut reader,
            &mut out,
            Language::En,
            false,
            &["10.255.0.45".to_owned()],
            8787,
            Some(18788),
            true,
        );

        assert!(ans.language.is_none());
        assert_eq!(ans.access_mode.as_deref(), Some("lan"));
        assert_eq!(ans.api_port, Some(18788));
        assert_eq!(ans.public_url.as_deref(), Some("http://192.168.50.8:18788"));
    }

    #[test]
    fn scripted_wizard_preserves_legacy_https_and_supports_new_lan_shorthand() {
        let legacy = parse_scripted_wizard_lines(
            vec![
                "https".to_owned(),
                "botseat.example.com".to_owned(),
                "9443".to_owned(),
            ],
            true,
        );
        assert_eq!(legacy.access_mode.as_deref(), Some("https"));
        assert_eq!(legacy.public_domain.as_deref(), Some("botseat.example.com"));
        assert_eq!(legacy.api_port, Some(9443));

        let lan = parse_scripted_wizard_lines(
            vec!["2".to_owned(), "10.255.0.45".to_owned(), "18787".to_owned()],
            false,
        );
        assert_eq!(lan.access_mode.as_deref(), Some("lan"));
        assert_eq!(lan.api_port, Some(18787));
        assert_eq!(lan.public_url.as_deref(), Some("http://10.255.0.45:18787"));
    }
}
