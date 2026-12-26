//! Bilingual (English / Simplified Chinese) localization and help renderer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Supported CLI display languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh-CN")]
    ZhCn,
}

impl Language {
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('_', "-");
        if normalized == "en" || normalized.starts_with("en-") {
            Some(Self::En)
        } else if normalized == "zh" || normalized == "zh-cn" || normalized.starts_with("zh-") {
            Some(Self::ZhCn)
        } else {
            None
        }
    }

    pub fn detect(flag: Option<&str>, env: &BTreeMap<String, String>) -> Self {
        if let Some(f) = flag
            && let Some(lang) = Self::parse(f)
        {
            return lang;
        }
        for key in ["BOTSEAT_LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(val) = env.get(key)
                && let Some(lang) = Self::parse(val)
            {
                return lang;
            }
        }
        Self::En
    }

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub fn text<'a>(&self, en: &'a str, zh: &'a str) -> &'a str {
        match self {
            Self::En => en,
            Self::ZhCn => zh,
        }
    }
}

/// Detect the active CLI display language from explicit opt-in (`BOTSEAT_LANGUAGE`).
/// Ambient `LANG`/`LC_ALL` is intentionally ignored so scripts and automated tests keep stable
/// English output unless the user explicitly opts into another language.
pub fn current_managed_language() -> Language {
    std::env::var("BOTSEAT_LANGUAGE")
        .ok()
        .and_then(|raw| Language::parse(&raw))
        .unwrap_or(Language::En)
}

/// User-facing bilingual messages for managed Lima / WSL2 engine detection and recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedEngineMessage {
    EnableVirtualization,
    EnableWsl,
    RebootRequired,
    WindowsCouldNotReportWslStatus,
    ManagedEngineRequiresWsl2,
    WslRequiresNatNetworking,
    UpdatingWslToCheckNetworkingMode,
    CouldNotDetermineWslNetworkingMode,
    CouldNotVerifyOwnership,
    VirtualMachineCouldNotReportState,
    InvalidApiPort,
}

/// Translate a `ManagedEngineMessage` into English or Simplified Chinese.
pub fn managed_engine_message(lang: Language, msg: ManagedEngineMessage) -> &'static str {
    let (en, zh) = match msg {
        ManagedEngineMessage::EnableVirtualization => (
            "Enable virtualization in your firmware, then retry.",
            "请在固件设置中开启虚拟化，再重试。",
        ),
        ManagedEngineMessage::EnableWsl => (
            "Enable WSL before deploying the managed engine.",
            "请先启用 WSL，再部署托管引擎。",
        ),
        ManagedEngineMessage::RebootRequired => (
            "Restart your computer, then reopen BotSeat to continue deployment.",
            "请重启电脑，然后重新打开 BotSeat 继续部署。",
        ),
        ManagedEngineMessage::WindowsCouldNotReportWslStatus => (
            "Windows could not report the WSL status.",
            "Windows 无法报告 WSL 状态。",
        ),
        ManagedEngineMessage::ManagedEngineRequiresWsl2 => {
            ("The managed engine requires WSL 2.", "托管引擎需要 WSL 2。")
        }
        ManagedEngineMessage::WslRequiresNatNetworking => (
            "The managed WSL engine requires NAT networking. Use an existing container engine or server if NAT is unavailable.",
            "WSL 托管引擎需要 NAT 网络。无法使用 NAT 时，请改用已有容器引擎或服务器。",
        ),
        ManagedEngineMessage::UpdatingWslToCheckNetworkingMode => (
            "Updating WSL to check networking mode…",
            "正在更新 WSL 以检查网络模式…",
        ),
        ManagedEngineMessage::CouldNotDetermineWslNetworkingMode => (
            "Could not determine the WSL networking mode.",
            "无法确定 WSL 网络模式。",
        ),
        ManagedEngineMessage::CouldNotVerifyOwnership => (
            "The managed engine could not verify ownership of botseat-engine.",
            "无法确认 botseat-engine 的归属。",
        ),
        ManagedEngineMessage::VirtualMachineCouldNotReportState => (
            "The managed virtual machine could not report its state.",
            "托管虚拟机无法报告状态。",
        ),
        ManagedEngineMessage::InvalidApiPort => (
            "Choose an API port outside the screen-viewer port range.",
            "请选择不在屏幕查看端口段内的 API 端口。",
        ),
    };
    lang.text(en, zh)
}

/// Format bilingual message instructing the user to retry with the original API port.
pub fn retry_with_original_api_port(lang: Language, port: u16) -> String {
    match lang {
        Language::En => format!("Retry with the original API port: {port}."),
        Language::ZhCn => format!("请使用原 API 端口 {port} 重试。"),
    }
}

/// Render bilingual global or topic help text.
pub fn render_help(lang: Language, topic: Option<&str>) -> String {
    if let Some(t) = topic {
        return render_topic_help(lang, t);
    }
    match lang {
        Language::En => format!(
            r#"BotSeat CLI {ver} — Single-binary dual-container deployment & operations tool

USAGE:
  botseat [GLOBAL OPTIONS] <COMMAND> [ARGS...]

GLOBAL OPTIONS:
  --dir <PATH>              Override installation directory
  --language <en|zh-CN>     Output language (or BOTSEAT_LANGUAGE)
  -h, --help                Show help information
  -v, --version             Show CLI version

INSTALL & BOOTSTRAP:
  install                   Download verified compose release and install stack (--sandbox none|docker|local-vm|wuying|e2b|daytona|boat)
  setup                     Interactive configuration wizard (6 remote access modes + --sandbox)
  bootstrap                 Non-interactive deploy (stdin owner JSON + --json-progress NDJSON + --sandbox)

STATUS, DIAGNOSTICS, UPDATE & MIGRATION:
  status, health            Read-only stack health & status snapshot (--json, --json-progress)
  doctor                    Deep host, engine, dual-container, DB, computer & inference checks
  update                    Durable background update with verification & automatic rollback
  migrate export|import     Portable Archive v1 export/import into fresh botseat_worker_pg

LIFECYCLE & OBSERVABILITY:
  start                     Start dual-container stack (worker + computer)
  stop                      Gracefully stop stack (worker 60s, computer 30s)
  restart [service]         Restart stack or single allowed service (worker|computer|caddy|voice-local)
  logs [service]            Stream or fetch redacted service logs (--json, --tail, -f)
  containers                List stack containers with deduplicated stats & disk usage
  uninstall                 Stop stack & preserve data by default (--purge removes all data)

PROVIDERS, MODELS & ACCOUNT:
  provider <subcmd>         Manage providers: list, login, logout, add, remove (personal only)
  model [subcmd]            Manage models: interactive, list, use, usage (usage is read-only)
  account update            Update owner username/password via worker stdin (revokes sessions)

ENGINE & RESOURCES:
  engine <subcmd>           status, start, stop, upgrade, rollback, remove, docker, enable-wsl
  resources <subcmd>        status, set (memory/CPU/concurrency & 75% nsdelegate mem_limit)

NETWORK & LOCAL OPERATIONS:
  proxy <subcmd>            status, set, test (stdin JSON, loopback mapping, NO_PROXY, 4 probes)
  autostart <subcmd>        status, set (managed engine login autostart)
  notifications <subcmd>    configure, status (APNs .p8 validation & hot reload)
  tailscale <subcmd>        enable, status, disable (private HTTPS only; Funnel forbidden)

Run `botseat help <command>` for detailed options."#,
            ver = env!("CARGO_PKG_VERSION")
        ),
        Language::ZhCn => format!(
            r#"BotSeat CLI {ver} — 单静态二进制双容器部署与运维工具

用法:
  botseat [全局选项] <子命令> [参数...]

全局选项:
  --dir <PATH>              指定安装目录（优先级高于环境变量与默认目录）
  --language <en|zh-CN>     设置输出语言（等同于 BOTSEAT_LANGUAGE）
  -h, --help                显示帮助信息
  -v, --version             显示 CLI 版本号

安装与引导:
  install                   下载并验签发布包，按 --sandbox（none|docker|local-vm|wuying|e2b|daytona|boat）安装栈
  setup                     交互式配置向导（支持 6 种远程访问模式与 --sandbox 沙箱切换）
  bootstrap                 无交互一键部署（仅 stdin 读凭据 JSON + --json-progress NDJSON + --sandbox）

状态、诊断、升级与迁移:
  status, health            纯只读状态与健康快照（--json, --json-progress）
  doctor                    宿主机、引擎、密钥权限、双容器、数据库、虚拟电脑与推理深度诊断
  update                    持久化后台升级（断线续跟、验签、--when-idle、失败自动回滚）
  migrate export|import     Portable Archive v1 导出与导入至全新 botseat_worker_pg 卷

双容器生命周期与观测:
  start                     启动双容器核心栈（worker + computer）
  stop                      优雅停止栈（同步 60s/30s 宽限期），保留全部数据与配置
  restart [service]         重启全栈或单个服务（worker|computer|caddy|voice-local）
  logs [service]            查看流式或脱敏 JSON 日志（--json, --tail, -f）
  containers                查看容器列表、实时资源统计与去重磁盘占用（--stats）
  uninstall                 默认停栈保数据，--purge 彻底清理卷、引擎与目录

模型服务商、模型与账号:
  provider <子命令>         服务商管理：list, login, logout, add, remove（仅个人空间）
  model [子命令]            模型管理：交互编辑、list, use、usage（usage 个人与企业均只读可用）
  account update            通过 worker stdin 更新所有者账号密码并吊销全端会话

容器引擎与资源配额:
  engine <子命令>           status, start, stop, upgrade, rollback, remove, docker, enable-wsl
  resources <子命令>        status, set（内存/CPU/并发配额与 75% nsdelegate mem_limit）

网络代理、自启、推送与 Tailscale:
  proxy <子命令>            status, set, test（stdin JSON、回环映射、强制 NO_PROXY、4 项探针）
  autostart <子命令>        status, set（托管引擎开机自启管理）
  notifications <子命令>    configure, status（APNs .p8 校验与热生效）
  tailscale <子命令>        enable, status, disable（仅私有 HTTPS，严禁开启 Funnel）

运行 `botseat help <子命令>` 查看具体子命令参数。"#,
            ver = env!("CARGO_PKG_VERSION")
        ),
    }
}

fn render_topic_help(lang: Language, topic: &str) -> String {
    let t = topic.trim().to_ascii_lowercase();
    let (en, zh) = match t.as_str() {
        "install" => (
            "botseat install [--version <v>] [--repository <owner/repo>] [--compose-url <url>] [--checksum-url <url>] [--signature-url <url>] [--project-name <name>] [--image-prefix <prefix>] [--sandbox <none|docker|local-vm|wuying|e2b|daytona|boat>] [--allow-prerelease] [--allow-unsigned] [--advanced] [--no-setup]",
            "botseat install [--version <v>] [--repository <owner/repo>] [--compose-url <url>] [--checksum-url <url>] [--signature-url <url>] [--project-name <name>] [--image-prefix <prefix>] [--sandbox <none|docker|local-vm|wuying|e2b|daytona|boat>] [--allow-prerelease] [--allow-unsigned] [--advanced] [--no-setup]\n下载并验签发布 Compose，原子写入 0600 配置并按沙箱模式启动（docker 双容器或非 docker 单 worker 容器）。",
        ),
        "setup" => (
            "botseat setup [--advanced] [--sandbox <none|docker|local-vm|wuying|e2b|daytona|boat>]\nInteractive configuration wizard supporting 6 remote access modes (local, private, tailscale, https, proxy, http) and BYO sandbox selection.",
            "botseat setup [--advanced] [--sandbox <none|docker|local-vm|wuying|e2b|daytona|boat>]\n交互配置向导，支持 6 种远程访问模式（local/private/tailscale/https/proxy/http）与 BYO 沙箱模式切换。",
        ),
        "bootstrap" => (
            "botseat bootstrap [--json-progress] [--engine <auto|external|managed>] [--sandbox <none|docker|local-vm|wuying|e2b|daytona|boat>] [--api-port <1..65535>] [--version <v>] [--accept-low-memory]\nReads owner credentials JSON strictly from non-TTY stdin (max 4096 bytes, 1500ms timeout).",
            "botseat bootstrap [--json-progress] [--engine <auto|external|managed>] [--sandbox <none|docker|local-vm|wuying|e2b|daytona|boat>] [--api-port <1..65535>] [--version <v>] [--accept-low-memory]\n无交互部署，仅从非 TTY stdin 读取所有者凭据 JSON（上限 4096 字节，超时 1500ms）；非 docker 沙箱模式仅启动单 worker 容器。",
        ),
        "status" | "health" => (
            "botseat status|health [--json] [--json-progress]\nStrictly read-only health and status check. Exit 0 when ready, 2 otherwise.",
            "botseat status|health [--json] [--json-progress]\n纯只读状态与健康检查。就绪退出 0，未就绪退出 2。",
        ),
        "doctor" => (
            "botseat doctor [--project-name <name>]\nDeep diagnostics across host, engine, secrets, dual containers, volumes, PG17, queue, computer 8790, push, storage, transcription, and personal short inference.",
            "botseat doctor [--project-name <name>]\n深度诊断宿主机、引擎、密钥权限、双容器、卷挂载、PG17、队列、Computer 8790、推送、存储、转写与个人短推理。",
        ),
        "update" => (
            "botseat update [--version <v>] [--repository <owner/repo>] [--compose-url <url>] [--checksum-url <url>] [--signature-url <url>] [--force] [--allow-downgrade] [--allow-prerelease] [--allow-unsigned] [--json-progress] [--when-idle]",
            "botseat update [--version <v>] [--repository <owner/repo>] [--compose-url <url>] [--checksum-url <url>] [--signature-url <url>] [--force] [--allow-downgrade] [--allow-prerelease] [--allow-unsigned] [--json-progress] [--when-idle]\n持久化后台升级，支持断线重连回放、签名校验、空闲门禁与失败自动回滚。",
        ),
        "migrate" => (
            "botseat migrate export --output <path> [--database-url <url>] [--source-kind <auto|v1|v2>]\nbotseat migrate import --archive <path> [--source-secret-stdin] [--database-url <url>]",
            "botseat migrate export --output <path> [--database-url <url>] [--source-kind <auto|v1|v2>]\nbotseat migrate import --archive <path> [--source-secret-stdin] [--database-url <url>]\nPortable Archive v1 导出与导入（绝不复用旧 botseat_postgres 卷）。",
        ),
        "start" | "stop" | "restart" | "logs" | "containers" | "uninstall" => (
            "Lifecycle commands: start, stop, restart [service] [--json] [--yes], logs [service] [-f|--follow] [--tail 10..1000] [--service <name>] [--json], containers [--json] [--stats], uninstall [--yes] [--purge].",
            "生命周期命令：start、stop、restart [service] [--json] [--yes]、logs [service] [-f|--follow] [--tail 10..1000] [--service <name>] [--json]、containers [--json] [--stats]、uninstall [--yes] [--purge]。",
        ),
        "provider" => (
            "botseat provider list | login [id] [--auth oauth|api-key] | logout [id] | add <id> --name <n> --base-url <url> --api <kind> [--model <m>] [--context-window <n>] [--max-tokens <n>] [--reasoning] [--no-auth] | remove <id>",
            "botseat provider list | login [id] [--auth oauth|api-key] | logout [id] | add <id> --name <n> --base-url <url> --api <kind> [...] | remove <id>\n企业空间自动拦截（enterprise_model_managed_by_hub，退出码 2）。",
        ),
        "model" => (
            "botseat model | model list [providerId] | model use <providerId> <modelId> [--thinking off|minimal|low|medium|high|xhigh|max] | model usage [--json]",
            "botseat model | model list [providerId] | model use <providerId> <modelId> [--thinking ...] | model usage [--json]\n企业空间仅放行只读 model usage。",
        ),
        "account" => (
            "botseat account update [--username <name>] [--password]\nNever pass plaintext password after --password; password is read securely via hidden prompt or stdin.",
            "botseat account update [--username <name>] [--password]\n严禁在 --password 后附带明文密码；密码仅通过隐藏输入或 stdin 读取。",
        ),
        "engine" => (
            "botseat engine status [--json] [--engine auto|external|managed] | start | stop | upgrade --version <v> --yes | rollback --yes | remove --purge-data | docker -- <args...> | enable-wsl --yes",
            "botseat engine status [--json] [--engine auto|external|managed] | start | stop | upgrade --version <v> --yes | rollback --yes | remove --purge-data | docker -- <args...> | enable-wsl --yes",
        ),
        "resources" => (
            "botseat resources status [--json]\nbotseat resources set [--computer-memory <size>] [--desktop-memory <size>] [--computer-cpu <n|none>] [--worker-concurrency <1..64>] [--engine-memory <size>] [--engine-cpu <n>] [--apply-wslconfig] [--restart-wsl] [--json] [--yes]",
            "botseat resources status [--json]\nbotseat resources set [--computer-memory <size>] [--desktop-memory <size>] [--computer-cpu <n|none>] [--worker-concurrency <1..64>] [--engine-memory <size>] [--engine-cpu <n>] [--apply-wslconfig] [--restart-wsl] [--json] [--yes]",
        ),
        "proxy" => (
            "botseat proxy status [--json] | set --config-stdin [--yes] [--json] | test --config-stdin [--json]",
            "botseat proxy status [--json] | set --config-stdin [--yes] [--json] | test --config-stdin [--json]",
        ),
        "autostart" => (
            "botseat autostart status [--json] | set --enabled <true|false> [--json]",
            "botseat autostart status [--json] | set --enabled <true|false> [--json]",
        ),
        "notifications" => (
            "botseat notifications configure (--config <json> | --key-file <p8> --key-id <id> --team-id <id> --topic <bundle>)\nbotseat notifications status",
            "botseat notifications configure (--config <json> | --key-file <p8> --key-id <id> --team-id <id> --topic <bundle>)\nbotseat notifications status",
        ),
        "tailscale" => (
            "botseat tailscale enable [--https-port <1..65535>] [--json] | status [--json] | disable [--json]\nPrivate Serve HTTPS only; Tailscale Funnel is strictly forbidden.",
            "botseat tailscale enable [--https-port <1..65535>] [--json] | status [--json] | disable [--json]\n仅启用私有 Serve HTTPS，严禁开启公网 Funnel。",
        ),
        _ => return render_help(lang, None),
    };
    lang.text(en, zh).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_language_precedence_and_renders_bilingual_help() {
        let mut env = BTreeMap::new();
        env.insert("LANG".to_owned(), "zh_CN.UTF-8".to_owned());
        assert_eq!(Language::detect(None, &env), Language::ZhCn);
        assert_eq!(Language::detect(Some("en"), &env), Language::En);

        let zh_help = render_help(Language::ZhCn, None);
        assert!(zh_help.contains("单静态二进制双容器部署与运维工具"));
        let en_help = render_help(Language::En, None);
        assert!(en_help.contains("Single-binary dual-container deployment"));

        assert_eq!(
            managed_engine_message(
                Language::En,
                ManagedEngineMessage::UpdatingWslToCheckNetworkingMode
            ),
            "Updating WSL to check networking mode…"
        );
        assert_eq!(
            managed_engine_message(
                Language::ZhCn,
                ManagedEngineMessage::UpdatingWslToCheckNetworkingMode
            ),
            "正在更新 WSL 以检查网络模式…"
        );
        assert_eq!(
            managed_engine_message(
                Language::ZhCn,
                ManagedEngineMessage::CouldNotDetermineWslNetworkingMode
            ),
            "无法确定 WSL 网络模式。"
        );
        assert_eq!(
            retry_with_original_api_port(Language::En, 8787),
            "Retry with the original API port: 8787."
        );
        assert_eq!(
            retry_with_original_api_port(Language::ZhCn, 8787),
            "请使用原 API 端口 8787 重试。"
        );
    }
}
