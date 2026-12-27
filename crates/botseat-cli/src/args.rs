//! Full 41+ subcommand CLI parser, typo suggestion, `--password` plaintext rejection,
//! and desktop CLI version/prepare handshake.

use std::collections::BTreeMap;
use std::path::PathBuf;

use botseat_core::SandboxProviderKind;
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::i18n::{Language, render_help};

/// Known top-level subcommand names for edit-distance typo suggestions.
pub const KNOWN_SUBCOMMANDS: &[&str] = &[
    "help",
    "version",
    "install",
    "setup",
    "bootstrap",
    "status",
    "health",
    "doctor",
    "update",
    "migrate",
    "start",
    "stop",
    "restart",
    "logs",
    "containers",
    "uninstall",
    "provider",
    "model",
    "account",
    "engine",
    "resources",
    "proxy",
    "autostart",
    "notifications",
    "tailscale",
    "update-agent",
];

#[derive(Debug, Parser)]
#[command(
    name = "botseat",
    version = env!("CARGO_PKG_VERSION"),
    disable_help_flag = true,
    disable_version_flag = true,
    disable_help_subcommand = true,
    about = "BotSeat single-binary dual-container deployment & operations CLI"
)]
pub struct RawCli {
    /// Override installation directory.
    #[arg(long, global = true)]
    pub dir: Option<PathBuf>,

    /// Output language (`en` or `zh-CN`).
    #[arg(long, global = true)]
    pub language: Option<String>,

    /// Show help.
    #[arg(short = 'h', long = "help", global = true)]
    pub help: bool,

    /// Show version.
    #[arg(short = 'v', long = "version")]
    pub version: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand, Clone)]
pub enum Command {
    /// Show global or topic help.
    Help { topic: Option<String> },
    /// Show CLI version (or desktop prepare JSON).
    Version,
    /// Download verified release compose and install dual-container stack.
    Install(InstallArgs),
    /// Interactive configuration wizard.
    Setup(SetupArgs),
    /// Non-interactive deploy for desktop hosts.
    Bootstrap(BootstrapArgs),
    /// Read-only status snapshot.
    #[command(alias = "health")]
    Status(StatusArgs),
    /// Deep diagnostics across host, engine, dual containers, DB, computer, and inference.
    Doctor(DoctorArgs),
    /// Durable background update with verification and automatic rollback.
    Update(UpdateArgs),
    /// Portable Archive v1 export/import for legacy migration and cold backup.
    Migrate(MigrateCommand),
    /// Start dual-container stack.
    Start,
    /// Gracefully stop dual-container stack.
    Stop,
    /// Restart stack or single allowed service.
    Restart(RestartArgs),
    /// View or export redacted logs.
    Logs(LogsArgs),
    /// Inspect containers and deduplicated stats/disk usage.
    Containers(ContainersArgs),
    /// Stop stack and optionally purge all data.
    Uninstall(UninstallArgs),
    /// Manage personal inference providers (blocked in enterprise spaces).
    Provider(ProviderCommand),
    /// Manage personal models or inspect read-only token usage.
    Model(ModelCommand),
    /// Manage local owner account credentials.
    Account(AccountCommand),
    /// Inspect and manage external or managed container engine.
    Engine(EngineCommand),
    /// Inspect and adjust container/engine memory, CPU, and concurrency quotas.
    Resources(ResourcesCommand),
    /// Inspect, configure, and test network proxy settings.
    Proxy(ProxyCommand),
    /// Manage managed-engine login autostart.
    Autostart(AutostartCommand),
    /// Configure and inspect APNs push notification credentials.
    Notifications(NotificationsCommand),
    /// Configure private Tailscale Serve HTTPS (Funnel strictly forbidden).
    Tailscale(TailscaleCommand),
    /// Internal background UpdateAgent service entry.
    #[command(name = "update-agent", hide = true)]
    UpdateAgent(UpdateAgentArgs),
    /// Internal detached background update worker spawned by `botseat update`.
    #[command(name = "__update-worker", hide = true)]
    UpdateWorker(UpdateWorkerArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum SandboxProviderArg {
    None,
    #[default]
    Docker,
    #[value(name = "os-sandbox")]
    OsSandbox,
    #[value(name = "local-vm")]
    LocalVm,
    Wuying,
    E2b,
    Daytona,
    Boat,
}

impl From<SandboxProviderArg> for SandboxProviderKind {
    fn from(value: SandboxProviderArg) -> Self {
        match value {
            SandboxProviderArg::None => Self::None,
            SandboxProviderArg::Docker => Self::Docker,
            SandboxProviderArg::OsSandbox => Self::OsSandbox,
            SandboxProviderArg::LocalVm => Self::LocalVm,
            SandboxProviderArg::Wuying => Self::Wuying,
            SandboxProviderArg::E2b => Self::E2b,
            SandboxProviderArg::Daytona => Self::Daytona,
            SandboxProviderArg::Boat => Self::Boat,
        }
    }
}

#[derive(Debug, Args, Clone)]
pub struct InstallArgs {
    #[arg(long)]
    pub version: Option<String>,
    #[arg(long)]
    pub repository: Option<String>,
    #[arg(long = "release-base-url")]
    pub release_base_url: Option<String>,
    #[arg(long = "compose-url")]
    pub compose_url: Option<String>,
    #[arg(long = "checksum-url")]
    pub checksum_url: Option<String>,
    #[arg(long = "signature-url")]
    pub signature_url: Option<String>,
    #[arg(long = "project-name")]
    pub project_name: Option<String>,
    #[arg(long = "image-prefix")]
    pub image_prefix: Option<String>,
    #[arg(long, value_enum, default_value = "auto")]
    pub engine: EngineSelector,
    #[arg(long, value_enum)]
    pub sandbox: Option<SandboxProviderArg>,
    #[arg(long = "api-port")]
    pub api_port: Option<u16>,
    #[arg(long = "allow-prerelease")]
    pub allow_prerelease: bool,
    #[arg(long = "allow-unsigned")]
    pub allow_unsigned: bool,
    #[arg(long)]
    pub advanced: bool,
    #[arg(long = "no-setup")]
    pub no_setup: bool,
}

impl Default for InstallArgs {
    fn default() -> Self {
        Self {
            version: None,
            repository: None,
            release_base_url: None,
            compose_url: None,
            checksum_url: None,
            signature_url: None,
            project_name: None,
            image_prefix: None,
            engine: EngineSelector::Auto,
            sandbox: None,
            api_port: None,
            allow_prerelease: false,
            allow_unsigned: false,
            advanced: false,
            no_setup: false,
        }
    }
}

#[derive(Debug, Args, Clone, Default)]
pub struct SetupArgs {
    #[arg(long)]
    pub advanced: bool,
    #[arg(long, value_enum)]
    pub sandbox: Option<SandboxProviderArg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EngineSelector {
    Auto,
    Native,
    External,
    Managed,
}

impl EngineSelector {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Native => "native",
            Self::External => "external",
            Self::Managed => "managed",
        }
    }
}

#[derive(Debug, Args, Clone)]
pub struct BootstrapArgs {
    #[arg(long = "json-progress")]
    pub json_progress: bool,
    #[arg(long, value_enum, default_value = "auto")]
    pub engine: EngineSelector,
    #[arg(long, value_enum)]
    pub sandbox: Option<SandboxProviderArg>,
    #[arg(long = "api-port")]
    pub api_port: Option<u16>,
    #[arg(long)]
    pub version: Option<String>,
    #[arg(long = "accept-low-memory")]
    pub accept_low_memory: bool,
    #[arg(long)]
    pub repository: Option<String>,
    #[arg(long = "release-base-url")]
    pub release_base_url: Option<String>,
    #[arg(long = "compose-url")]
    pub compose_url: Option<String>,
    #[arg(long = "checksum-url")]
    pub checksum_url: Option<String>,
    #[arg(long = "signature-url")]
    pub signature_url: Option<String>,
    #[arg(long = "allow-unsigned")]
    pub allow_unsigned: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct StatusArgs {
    #[arg(long)]
    pub json: bool,
    #[arg(long = "json-progress")]
    pub json_progress: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct DoctorArgs {
    #[arg(long = "project-name")]
    pub project_name: Option<String>,
}

#[derive(Debug, Args, Clone, Default)]
pub struct UpdateArgs {
    #[arg(long)]
    pub version: Option<String>,
    #[arg(long)]
    pub repository: Option<String>,
    #[arg(long = "compose-url")]
    pub compose_url: Option<String>,
    #[arg(long = "checksum-url")]
    pub checksum_url: Option<String>,
    #[arg(long = "signature-url")]
    pub signature_url: Option<String>,
    #[arg(long)]
    pub force: bool,
    #[arg(long = "allow-downgrade")]
    pub allow_downgrade: bool,
    #[arg(long = "allow-prerelease")]
    pub allow_prerelease: bool,
    #[arg(long = "allow-unsigned")]
    pub allow_unsigned: bool,
    #[arg(long = "json-progress")]
    pub json_progress: bool,
    #[arg(long = "when-idle")]
    pub when_idle: bool,
}

#[derive(Debug, Args, Clone)]
pub struct MigrateCommand {
    #[command(subcommand)]
    pub action: MigrateSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum MigrateSubcommand {
    /// Initialize an empty connected personal server from OutcomeGo (JSON request on stdin).
    Push,
    /// Discover existing OutcomeGo (Docker) instances locally or on a remote SSH host.
    Discover {
        /// Optional local directory to probe in addition to default OutcomeGo/BotSeat paths.
        #[arg(long = "source-dir")]
        source_dir: Option<PathBuf>,
        /// Read remote SSH connection JSON from non-TTY stdin (`host`, `port`, `username`, `auth`).
        #[arg(long = "ssh-stdin")]
        ssh_stdin: bool,
    },
    /// Pull and import an OutcomeGo instance (local Docker or remote SSH) directly into BotSeat.
    Pull {
        #[arg(long = "database-url")]
        database_url: Option<String>,
        #[arg(long = "asset-root")]
        asset_root: Option<PathBuf>,
        #[arg(long = "workspace-root")]
        workspace_root: Option<PathBuf>,
        #[arg(long = "agent-data-root")]
        agent_data_root: Option<PathBuf>,
        #[arg(long = "json-progress")]
        json_progress: bool,
    },
    Export {
        #[arg(long)]
        output: PathBuf,
        #[arg(long = "database-url")]
        database_url: Option<String>,
        #[arg(long = "source-kind", default_value = "auto")]
        source_kind: String,
        #[arg(long = "asset-root")]
        asset_root: Option<PathBuf>,
        #[arg(long = "workspace-root")]
        workspace_root: Option<PathBuf>,
    },
    Import {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long = "source-secret-stdin")]
        source_secret_stdin: bool,
        #[arg(long = "database-url")]
        database_url: Option<String>,
        #[arg(long = "asset-root")]
        asset_root: Option<PathBuf>,
    },
}

#[derive(Debug, Args, Clone, Default)]
pub struct RestartArgs {
    pub service: Option<String>,
    #[arg(long)]
    pub json: bool,
    #[arg(short = 'y', long = "yes")]
    pub yes: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct LogsArgs {
    pub service: Option<String>,
    #[arg(short = 'f', long = "follow")]
    pub follow: bool,
    #[arg(long, default_value_t = 200)]
    pub tail: usize,
    #[arg(long = "service")]
    pub service_flag: Option<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct ContainersArgs {
    #[arg(long)]
    pub json: bool,
    #[arg(long)]
    pub stats: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct UninstallArgs {
    #[arg(short = 'y', long = "yes")]
    pub yes: bool,
    #[arg(long)]
    pub purge: bool,
}

#[derive(Debug, Args, Clone)]
pub struct ProviderCommand {
    #[command(subcommand)]
    pub action: ProviderSubcommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProviderAuthMode {
    Oauth,
    #[value(name = "api-key")]
    ApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProviderApiKind {
    #[value(name = "openai-completions")]
    OpenaiCompletions,
    #[value(name = "openai-responses")]
    OpenaiResponses,
    #[value(name = "anthropic-messages")]
    AnthropicMessages,
    #[value(name = "google-generative-ai")]
    GoogleGenerativeAi,
}

impl ProviderApiKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::OpenaiCompletions => "openai-completions",
            Self::OpenaiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
            Self::GoogleGenerativeAi => "google-generative-ai",
        }
    }
}

#[derive(Debug, Subcommand, Clone)]
pub enum ProviderSubcommand {
    List,
    Login {
        #[arg(value_name = "providerId")]
        provider_id: Option<String>,
        #[arg(long, value_enum)]
        auth: Option<ProviderAuthMode>,
    },
    Logout {
        #[arg(value_name = "providerId")]
        provider_id: Option<String>,
    },
    Add {
        #[arg(value_name = "providerId")]
        provider_id: String,
        #[arg(long)]
        name: String,
        #[arg(long = "base-url")]
        base_url: String,
        #[arg(long, value_enum)]
        api: ProviderApiKind,
        #[arg(long)]
        model: Option<String>,
        #[arg(long = "context-window")]
        context_window: Option<u32>,
        #[arg(long = "max-tokens")]
        max_tokens: Option<u32>,
        #[arg(long)]
        reasoning: bool,
        #[arg(long = "no-auth")]
        no_auth: bool,
    },
    Remove {
        #[arg(value_name = "providerId")]
        provider_id: String,
    },
}

#[derive(Debug, Args, Clone)]
pub struct ModelCommand {
    #[command(subcommand)]
    pub action: Option<ModelSubcommand>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ThinkingLevel {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Subcommand, Clone)]
pub enum ModelSubcommand {
    List {
        #[arg(value_name = "providerId")]
        provider_id: Option<String>,
    },
    Use {
        #[arg(value_name = "providerId")]
        provider_id: String,
        #[arg(value_name = "modelId")]
        model_id: String,
        #[arg(long, value_enum)]
        thinking: Option<ThinkingLevel>,
    },
    Usage {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args, Clone)]
pub struct AccountCommand {
    #[command(subcommand)]
    pub action: AccountSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum AccountSubcommand {
    Update {
        #[arg(long)]
        username: Option<String>,
        /// Flag only: password is read securely via hidden prompt or stdin, never argv.
        #[arg(long)]
        password: bool,
    },
}

#[derive(Debug, Args, Clone)]
pub struct EngineCommand {
    #[command(subcommand)]
    pub action: EngineSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum EngineSubcommand {
    Status {
        #[arg(long)]
        json: bool,
        #[arg(long, value_enum, default_value = "auto")]
        engine: EngineSelector,
    },
    Start {
        #[arg(long = "release-base-url")]
        release_base_url: Option<String>,
        #[arg(long = "allow-unsigned")]
        allow_unsigned: bool,
    },
    Stop,
    Upgrade {
        #[arg(long)]
        version: String,
        #[arg(long = "release-base-url")]
        release_base_url: Option<String>,
        #[arg(long = "allow-unsigned")]
        allow_unsigned: bool,
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
    Rollback {
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
    Remove {
        #[arg(long = "purge-data")]
        purge_data: bool,
    },
    Docker {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    #[command(name = "enable-wsl")]
    EnableWsl {
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
}

#[derive(Debug, Args, Clone)]
pub struct ResourcesCommand {
    #[command(subcommand)]
    pub action: ResourcesSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum ResourcesSubcommand {
    Status {
        #[arg(long)]
        json: bool,
    },
    Set {
        #[arg(long = "computer-memory")]
        computer_memory: Option<String>,
        #[arg(long = "desktop-memory")]
        desktop_memory: Option<String>,
        #[arg(long = "computer-cpu")]
        computer_cpu: Option<String>,
        #[arg(long = "worker-concurrency")]
        worker_concurrency: Option<u32>,
        #[arg(long = "engine-memory")]
        engine_memory: Option<String>,
        #[arg(long = "engine-cpu")]
        engine_cpu: Option<u32>,
        #[arg(long = "apply-wslconfig")]
        apply_wslconfig: bool,
        #[arg(long = "restart-wsl")]
        restart_wsl: bool,
        #[arg(long)]
        json: bool,
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
}

#[derive(Debug, Args, Clone)]
pub struct ProxyCommand {
    #[command(subcommand)]
    pub action: ProxySubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum ProxySubcommand {
    Status {
        #[arg(long)]
        json: bool,
    },
    Set {
        #[arg(long = "config-stdin")]
        config_stdin: bool,
        #[arg(short = 'y', long = "yes")]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    Test {
        #[arg(long = "config-stdin")]
        config_stdin: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args, Clone)]
pub struct AutostartCommand {
    #[command(subcommand)]
    pub action: AutostartSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum AutostartSubcommand {
    Status {
        #[arg(long)]
        json: bool,
    },
    Set {
        #[arg(long, action = clap::ArgAction::Set)]
        enabled: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args, Clone)]
pub struct NotificationsCommand {
    #[command(subcommand)]
    pub action: NotificationsSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum NotificationsSubcommand {
    Configure {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long = "key-file")]
        key_file: Option<PathBuf>,
        #[arg(long = "key-id")]
        key_id: Option<String>,
        #[arg(long = "team-id")]
        team_id: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    Status,
}

#[derive(Debug, Args, Clone)]
pub struct TailscaleCommand {
    #[command(subcommand)]
    pub action: TailscaleSubcommand,
}

#[derive(Debug, Subcommand, Clone)]
pub enum TailscaleSubcommand {
    Enable {
        #[arg(long = "https-port")]
        https_port: Option<u16>,
        #[arg(long)]
        json: bool,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
    Disable {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args, Clone, Default)]
pub struct UpdateAgentArgs {
    #[arg(long)]
    pub once: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct UpdateWorkerArgs {
    #[arg(long = "job-id")]
    pub job_id: String,
    #[arg(long)]
    pub version: Option<String>,
    #[arg(long)]
    pub repository: Option<String>,
    #[arg(long = "compose-url")]
    pub compose_url: Option<String>,
    #[arg(long = "checksum-url")]
    pub checksum_url: Option<String>,
    #[arg(long = "signature-url")]
    pub signature_url: Option<String>,
    #[arg(long)]
    pub force: bool,
    #[arg(long = "allow-downgrade")]
    pub allow_downgrade: bool,
    #[arg(long = "allow-prerelease")]
    pub allow_prerelease: bool,
    #[arg(long = "allow-unsigned")]
    pub allow_unsigned: bool,
    #[arg(long = "when-idle")]
    pub when_idle: bool,
}

/// Fast synchronous parse outcome.
#[derive(Debug)]
pub enum ParsedOutcome {
    PrintAndExitZero(String),
    DesktopPrepare {
        dir: Option<PathBuf>,
        language: Language,
    },
    Execute {
        dir: Option<PathBuf>,
        language: Language,
        command: Box<Command>,
    },
}

/// Parse raw CLI arguments, enforcing `--password` plaintext rejection, desktop CLI handshake,
/// bilingual help/version fast-path, and edit-distance typo suggestions.
pub fn parse_args(argv: &[String], env: &BTreeMap<String, String>) -> CliResult<ParsedOutcome> {
    let lang = detect_language_early(argv, env);

    // 1. Reject `--password <value>` or `--password=<value>` everywhere to keep passwords out of shell history.
    check_no_plaintext_password_arg(argv, lang)?;

    // 2. Validate desktop CLI version handshake if set.
    if let Some(expected_ver) = env.get("BOTSEAT_DESKTOP_CLI_VERSION") {
        let trimmed = expected_ver.trim();
        let current = env!("CARGO_PKG_VERSION");
        if !trimmed.is_empty() && trimmed != current {
            return Err(CliError::new(
                DeployErrorCode::CliVersionMismatch,
                lang.text(
                    &format!(
                        "CLI version mismatch: desktop requested {trimmed}, binary is {current}"
                    ),
                    &format!("CLI 版本不匹配：桌面端要求 {trimmed}，当前二进制版本为 {current}"),
                ),
            ));
        }
    }

    // 3. Parse with clap.
    let parsed = match RawCli::try_parse_from(argv) {
        Ok(cli) => cli,
        Err(err) => {
            if let Some(suggestion) = suggest_subcommand_typo(argv, lang) {
                return Err(CliError::invalid_input(suggestion));
            }
            return Err(CliError::invalid_input(err.to_string().trim().to_owned()));
        }
    };

    let resolved_lang = Language::detect(parsed.language.as_deref(), env);
    if let Some(raw_lang) = parsed.language.as_deref()
        && Language::parse(raw_lang).is_none()
    {
        return Err(CliError::invalid_input(resolved_lang.text(
            "Unsupported --language value. Expected `en` or `zh-CN`.",
            "不支持的 --language 参数值，仅允许 `en` 或 `zh-CN`。",
        )));
    }

    // 4. Fast-path --version / version.
    if parsed.version || matches!(parsed.command, Some(Command::Version)) {
        if env
            .get("BOTSEAT_DESKTOP_CLI_PREPARE")
            .is_some_and(|v| !v.trim().is_empty() && v.trim() != "0")
        {
            return Ok(ParsedOutcome::DesktopPrepare {
                dir: parsed.dir,
                language: resolved_lang,
            });
        }
        return Ok(ParsedOutcome::PrintAndExitZero(format!(
            "botseat {}",
            env!("CARGO_PKG_VERSION")
        )));
    }

    // 5. Fast-path --help / help / no command.
    if parsed.help {
        let topic = parsed.command.as_ref().map(command_topic_name);
        return Ok(ParsedOutcome::PrintAndExitZero(render_help(
            resolved_lang,
            topic,
        )));
    }
    match parsed.command {
        None => Ok(ParsedOutcome::PrintAndExitZero(render_help(
            resolved_lang,
            None,
        ))),
        Some(Command::Help { topic }) => Ok(ParsedOutcome::PrintAndExitZero(render_help(
            resolved_lang,
            topic.as_deref(),
        ))),
        Some(cmd) => Ok(ParsedOutcome::Execute {
            dir: parsed.dir,
            language: resolved_lang,
            command: Box::new(cmd),
        }),
    }
}

fn command_topic_name(cmd: &Command) -> &'static str {
    match cmd {
        Command::Help { .. } => "help",
        Command::Version => "version",
        Command::Install(_) => "install",
        Command::Setup(_) => "setup",
        Command::Bootstrap(_) => "bootstrap",
        Command::Status(_) => "status",
        Command::Doctor(_) => "doctor",
        Command::Update(_) => "update",
        Command::Migrate(_) => "migrate",
        Command::Start => "start",
        Command::Stop => "stop",
        Command::Restart(_) => "restart",
        Command::Logs(_) => "logs",
        Command::Containers(_) => "containers",
        Command::Uninstall(_) => "uninstall",
        Command::Provider(_) => "provider",
        Command::Model(_) => "model",
        Command::Account(_) => "account",
        Command::Engine(_) => "engine",
        Command::Resources(_) => "resources",
        Command::Proxy(_) => "proxy",
        Command::Autostart(_) => "autostart",
        Command::Notifications(_) => "notifications",
        Command::Tailscale(_) => "tailscale",
        Command::UpdateAgent(_) => "update-agent",
        Command::UpdateWorker(_) => "update",
    }
}

fn detect_language_early(argv: &[String], env: &BTreeMap<String, String>) -> Language {
    let mut i = 1;
    while i < argv.len() {
        let a = &argv[i];
        if a == "--" {
            break;
        }
        if let Some(v) = a.strip_prefix("--language=") {
            return Language::detect(Some(v), env);
        }
        if a == "--language" && i + 1 < argv.len() {
            return Language::detect(Some(&argv[i + 1]), env);
        }
        i += 1;
    }
    Language::detect(None, env)
}

fn check_no_plaintext_password_arg(argv: &[String], lang: Language) -> CliResult<()> {
    let mut i = 1;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--" {
            break;
        }
        if arg.starts_with("--password=") {
            return Err(CliError::invalid_input(lang.text(
                "Passing a plaintext password via --password=<value> is forbidden to keep credentials out of shell history. Use `--password` without a value or pass credentials via stdin.",
                "禁止通过 --password=<明文> 传入密码以防泄露至 Shell 历史。请仅传 `--password` 标志或通过 stdin 传入凭据。",
            ))
            .with_field("password"));
        }
        if arg == "--password"
            && let Some(next) = argv.get(i + 1)
            && !next.starts_with('-')
        {
            return Err(CliError::invalid_input(lang.text(
                "Passing a plaintext password after --password is forbidden to keep credentials out of shell history. Use `--password` without a value or pass credentials via stdin.",
                "禁止在 --password 后紧跟明文密码以防泄露至 Shell 历史。请仅传 `--password` 标志或通过 stdin 传入凭据。",
            ))
            .with_field("password"));
        }
        i += 1;
    }
    Ok(())
}

fn suggest_subcommand_typo(argv: &[String], lang: Language) -> Option<String> {
    // Find first positional token after program name, skipping global flags and their values.
    let mut i = 1;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--dir" || arg == "--language" {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if KNOWN_SUBCOMMANDS.contains(&arg.as_str()) {
            return None;
        }
        let best = find_closest_command(arg)?;
        return Some(match lang {
            Language::En => format!("Unknown command `{arg}`. Did you mean `{best}`?"),
            Language::ZhCn => format!("未知命令 `{arg}`。你是不是想输入 `{best}`？"),
        });
    }
    None
}

/// Compute Levenshtein edit distance and return closest known command within threshold 2.
pub fn find_closest_command(input: &str) -> Option<&'static str> {
    let needle = input.to_ascii_lowercase();
    let mut best: Option<(&'static str, usize)> = None;
    for &cand in KNOWN_SUBCOMMANDS {
        let d = levenshtein(&needle, cand);
        if d <= 2 && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((cand, d));
        }
    }
    best.map(|(c, _)| c)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn rejects_plaintext_password_arguments() {
        let env = BTreeMap::new();
        let err = parse_args(
            &to_argv(&["botseat", "account", "update", "--password", "secret123"]),
            &env,
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.field.as_deref(), Some("password"));

        let err2 = parse_args(
            &to_argv(&["botseat", "account", "update", "--password=secret123"]),
            &env,
        )
        .unwrap_err();
        assert_eq!(err2.exit_code(), 2);

        // Flag-only --password is accepted.
        let ok = parse_args(
            &to_argv(&[
                "botseat",
                "account",
                "update",
                "--username",
                "alice",
                "--password",
            ]),
            &env,
        )
        .unwrap();
        assert!(matches!(
            ok,
            ParsedOutcome::Execute { command, .. } if matches!(*command, Command::Account(_))
        ));
    }

    #[test]
    fn suggests_close_subcommands_on_typos() {
        let env = BTreeMap::new();
        let err = parse_args(&to_argv(&["botseat", "statu"]), &env).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.message.contains("status"));

        let err_zh =
            parse_args(&to_argv(&["botseat", "--language", "zh-CN", "doctr"]), &env).unwrap_err();
        assert!(err_zh.message.contains("doctor"));
    }

    #[test]
    fn validates_desktop_cli_version_and_prepare() {
        let mut env = BTreeMap::new();
        env.insert("BOTSEAT_DESKTOP_CLI_VERSION".to_owned(), "9.9.9".to_owned());
        let err = parse_args(&to_argv(&["botseat", "--version"]), &env).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::CliVersionMismatch);
        assert_eq!(err.exit_code(), 3);

        env.insert(
            "BOTSEAT_DESKTOP_CLI_VERSION".to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
        );
        env.insert("BOTSEAT_DESKTOP_CLI_PREPARE".to_owned(), "1".to_owned());
        let ok = parse_args(&to_argv(&["botseat", "--version"]), &env).unwrap();
        assert!(matches!(ok, ParsedOutcome::DesktopPrepare { .. }));
    }

    #[test]
    fn parses_all_subcommand_families() {
        let env = BTreeMap::new();
        let cases: &[&[&str]] = &[
            &["botseat", "install", "--no-setup", "--allow-unsigned"],
            &["botseat", "setup", "--advanced"],
            &[
                "botseat",
                "bootstrap",
                "--json-progress",
                "--engine",
                "external",
                "--api-port",
                "8787",
            ],
            &["botseat", "status", "--json"],
            &["botseat", "health", "--json-progress"],
            &["botseat", "doctor", "--project-name", "botseat"],
            &["botseat", "update", "--when-idle", "--json-progress"],
            &["botseat", "migrate", "export", "--output", "/tmp/out"],
            &[
                "botseat",
                "migrate",
                "import",
                "--archive",
                "/tmp/out",
                "--source-secret-stdin",
            ],
            &["botseat", "start"],
            &["botseat", "stop"],
            &["botseat", "restart", "worker", "--json", "--yes"],
            &["botseat", "logs", "worker", "--tail", "100", "--json"],
            &["botseat", "containers", "--json", "--stats"],
            &["botseat", "uninstall", "--yes", "--purge"],
            &["botseat", "provider", "list"],
            &[
                "botseat", "provider", "login", "openai", "--auth", "api-key",
            ],
            &["botseat", "provider", "logout", "openai"],
            &[
                "botseat",
                "provider",
                "add",
                "custom",
                "--name",
                "Custom",
                "--base-url",
                "https://api.example.com",
                "--api",
                "openai-completions",
            ],
            &["botseat", "provider", "remove", "custom"],
            &["botseat", "model"],
            &["botseat", "model", "list", "openai"],
            &[
                "botseat",
                "model",
                "use",
                "openai",
                "gpt-4.1",
                "--thinking",
                "high",
            ],
            &["botseat", "model", "usage", "--json"],
            &["botseat", "account", "update", "--username", "alice"],
            &["botseat", "engine", "status", "--json"],
            &["botseat", "engine", "start"],
            &["botseat", "engine", "stop"],
            &[
                "botseat",
                "engine",
                "upgrade",
                "--version",
                "1.2.0",
                "--yes",
            ],
            &["botseat", "engine", "rollback", "--yes"],
            &["botseat", "engine", "remove", "--purge-data"],
            &["botseat", "engine", "docker", "--", "ps", "-a"],
            &["botseat", "engine", "enable-wsl", "--yes"],
            &["botseat", "resources", "status", "--json"],
            &[
                "botseat",
                "resources",
                "set",
                "--computer-memory",
                "4g",
                "--desktop-memory",
                "2g",
                "--worker-concurrency",
                "4",
            ],
            &["botseat", "proxy", "status", "--json"],
            &[
                "botseat",
                "proxy",
                "set",
                "--config-stdin",
                "--yes",
                "--json",
            ],
            &["botseat", "proxy", "test", "--config-stdin", "--json"],
            &["botseat", "autostart", "status", "--json"],
            &["botseat", "autostart", "set", "--enabled", "true", "--json"],
            &["botseat", "notifications", "status"],
            &[
                "botseat",
                "notifications",
                "configure",
                "--key-file",
                "/tmp/k.p8",
                "--key-id",
                "ABC1234567",
                "--team-id",
                "DEF1234567",
                "--topic",
                "com.botseat.app",
            ],
            &[
                "botseat",
                "tailscale",
                "enable",
                "--https-port",
                "443",
                "--json",
            ],
            &["botseat", "tailscale", "status", "--json"],
            &["botseat", "tailscale", "disable", "--json"],
        ];

        for case in cases {
            let res = parse_args(&to_argv(case), &env);
            assert!(res.is_ok(), "failed to parse {case:?}: {res:?}");
        }
    }
}
