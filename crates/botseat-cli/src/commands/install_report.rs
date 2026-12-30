//! Install progress reporting, persistent install log, and post-install guidance.
//!
//! Every `botseat install` run writes a timestamped log under `<root>/logs/install-*.log`.
//! Progress lines are echoed to stderr when running as the production binary so the final
//! stdout payload stays a single summary block.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::Utc;
use uuid::Uuid;

use crate::commands::CommandContext;
use crate::config::atomic::{create_exclusive_0600, ensure_dir_0700};
use crate::errors::{CliError, CliResult};
use crate::i18n::Language;
use crate::process::CommandOutput;
use crate::redaction::SensitiveRedactor;

/// Number of install logs kept in `<root>/logs` (oldest are pruned first).
const KEEP_INSTALL_LOGS: usize = 10;
/// Max bytes of a subprocess stream copied into the install log.
const MAX_STREAM_LOG_BYTES: usize = 64 * 1024;
/// Env var through which `install.sh` / `install.ps1` hand their own transcript to the CLI.
pub const INSTALLER_LOG_ENV: &str = "BOTSEAT_INSTALLER_LOG";

const SYM_PENDING: &str = "\u{25C7}";
const SYM_DONE: &str = "\u{2713}";
const SYM_WARN: &str = "!";
const SYM_FAIL: &str = "\u{2717}";

pub struct InstallReporter {
    lang: Language,
    echo: bool,
    redactor: SensitiveRedactor,
    log_file: Option<File>,
    log_path: Option<PathBuf>,
    started: Instant,
}

impl InstallReporter {
    pub fn open(ctx: &CommandContext) -> Self {
        let mut redactor = SensitiveRedactor::new();
        redactor.register_env_map(&ctx.env);
        let (log_file, log_path) = match open_install_log(&ctx.paths.logs_dir()) {
            Ok((f, p)) => (Some(f), Some(p)),
            Err(_) => (None, None),
        };
        let mut rep = Self {
            lang: ctx.language,
            echo: ctx.stream_stdout,
            redactor,
            log_file,
            log_path,
            started: Instant::now(),
        };
        rep.write_log(&format!(
            "botseat {} install started (os={}, arch={}, root={})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            ctx.paths.root.display()
        ));
        rep.import_installer_transcript(ctx.env.get(INSTALLER_LOG_ENV).map(String::as_str));
        rep
    }

    pub fn language(&self) -> Language {
        self.lang
    }

    pub fn set_language(&mut self, lang: Language) {
        self.lang = lang;
    }

    pub fn register_secrets(&mut self, map: &std::collections::BTreeMap<String, String>) {
        self.redactor.register_env_map(map);
    }

    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// A stage that is starting (may take a while).
    pub fn step(&mut self, en: &str, zh: &str) {
        self.emit(SYM_PENDING, en, zh);
    }

    /// A stage that completed successfully.
    pub fn done(&mut self, en: &str, zh: &str) {
        self.emit(SYM_DONE, en, zh);
    }

    /// A non-fatal condition the user should know about.
    pub fn warn(&mut self, en: &str, zh: &str) {
        self.emit(SYM_WARN, en, zh);
    }

    /// Log-only detail line (never echoed to the terminal).
    pub fn detail(&mut self, line: &str) {
        self.write_log(&format!("  {line}"));
    }

    /// Record a subprocess result (exit status plus truncated stdout/stderr) in the log only.
    pub fn command_output(&mut self, label: &str, out: &CommandOutput) {
        self.write_log(&format!("  [{label}] exit status {}", out.status));
        for (stream, text) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let shown = truncate_tail(trimmed, MAX_STREAM_LOG_BYTES);
            for l in shown.lines() {
                self.write_log(&format!("  [{label} {stream}] {l}"));
            }
        }
    }

    /// Log a fatal error and append localized troubleshooting hints to its message.
    pub fn fail(&mut self, mut err: CliError) -> CliError {
        self.write_log(&format!("{SYM_FAIL} install failed: {}", err.message));
        let mut hint = String::new();
        if let Some(p) = &self.log_path {
            hint.push_str(&match self.lang {
                Language::En => format!("\n  Install log: {}", p.display()),
                Language::ZhCn => format!("\n  安装日志：{}", p.display()),
            });
        }
        hint.push_str(self.lang.text(
            "\n  Fix the problem above and rerun the installer, or run `botseat doctor` to diagnose. Reinstalling keeps existing data and secrets.",
            "\n  请根据上述错误处理后重新运行安装脚本，或执行 `botseat doctor` 诊断。重新安装会保留已有数据与密钥。",
        ));
        err.message.push_str(&hint);
        err
    }

    pub fn finish(&mut self) {
        self.write_log(&format!(
            "{SYM_DONE} install finished in {:.1}s",
            self.started.elapsed().as_secs_f64()
        ));
    }

    fn emit(&mut self, sym: &str, en: &str, zh: &str) {
        let text = self.lang.text(en, zh).to_owned();
        if self.echo {
            eprintln!("  {sym} {text}");
        }
        self.write_log(&format!("{sym} {text}"));
    }

    fn write_log(&mut self, line: &str) {
        let Some(f) = self.log_file.as_mut() else {
            return;
        };
        let redacted = self.redactor.redact(line);
        let ts = Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
        let elapsed = self.started.elapsed().as_secs_f64();
        let _ = writeln!(f, "[{ts} +{elapsed:>6.1}s] {redacted}");
    }

    fn import_installer_transcript(&mut self, path: Option<&str>) {
        let Some(path) = path.map(str::trim).filter(|p| !p.is_empty()) else {
            return;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        self.write_log("---- installer script transcript ----");
        let raw = raw.trim_start_matches('\u{feff}');
        for l in truncate_tail(raw.trim(), MAX_STREAM_LOG_BYTES).lines() {
            self.write_log(&format!("  {l}"));
        }
        self.write_log("---- end installer script transcript ----");
    }
}

fn truncate_tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn open_install_log(logs_dir: &Path) -> CliResult<(File, PathBuf)> {
    ensure_dir_0700(logs_dir)?;
    if let Ok(entries) = std::fs::read_dir(logs_dir) {
        let mut logs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("install-") && n.ends_with(".log"))
            })
            .collect();
        logs.sort();
        while logs.len() >= KEEP_INSTALL_LOGS {
            let oldest = logs.remove(0);
            let _ = std::fs::remove_file(oldest);
        }
    }
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
    let short = &Uuid::new_v4().to_string()[..8];
    let path = logs_dir.join(format!("install-{ts}-{short}.log"));
    let file = create_exclusive_0600(&path)?;
    Ok((file, path))
}

/// Facts about a finished installation used to render post-install guidance.
pub struct InstallSummary {
    pub version: String,
    pub root: PathBuf,
    pub engine: String,
    pub sandbox: String,
    pub project: Option<String>,
    pub access_url: String,
    pub access_mode: String,
    pub api_port: u16,
    pub log_path: Option<PathBuf>,
}

/// Render the final, localized post-install message (stdout).
pub fn render_install_guidance(lang: Language, s: &InstallSummary) -> String {
    let mut out = String::new();
    let runtime = match &s.project {
        Some(p) => format!(
            "{} (compose project `{p}`, sandbox `{}`)",
            s.engine, s.sandbox
        ),
        None => format!("{} (sandbox `{}`)", s.engine, s.sandbox),
    };
    let runtime_zh = match &s.project {
        Some(p) => format!("{}（Compose 项目 `{p}`，沙箱 `{}`）", s.engine, s.sandbox),
        None => format!("{}（沙箱 `{}`）", s.engine, s.sandbox),
    };
    let remote = s.access_mode != "local";

    match lang {
        Language::En => {
            out.push_str(&format!(
                "{SYM_DONE} Installed BotSeat {} — services are running and passed the health check.\n\n",
                s.version
            ));
            out.push_str(&format!("  Access URL     {}\n", s.access_url));
            out.push_str(&format!("  Install dir    {}\n", s.root.display()));
            out.push_str(&format!("  Runtime        {runtime}\n"));
            if let Some(p) = &s.log_path {
                out.push_str(&format!("  Install log    {}\n", p.display()));
            }
            out.push_str("\nNext steps:\n");
            out.push_str(&format!(
                "  1. Open {} in a browser, or enter it under \"Connect to server\" in the BotSeat desktop/mobile app.\n",
                s.access_url
            ));
            out.push_str(
                "  2. The first visit asks you to create the owner account. Do this right away: the first account created becomes the owner.\n",
            );
            out.push_str(
                "  3. Configure a model provider in Settings, then create your first bot.\n",
            );
            if remote {
                out.push_str(&format!(
                    "  4. If other devices cannot connect, allow inbound TCP {} in the host firewall / cloud security group.\n",
                    s.api_port
                ));
                out.push_str(
                    "  5. Traffic is plain HTTP. For access beyond a trusted network, put nginx or Caddy with HTTPS in front.\n",
                );
            } else {
                out.push_str(
                    "  4. This server only listens on 127.0.0.1. Run `botseat setup` to enable LAN access later.\n",
                );
            }
            out.push_str("\nCommon commands:\n");
            for (cmd, desc) in [
                ("botseat status", "Show service status"),
                ("botseat logs -f", "Follow service logs"),
                ("botseat restart", "Restart services"),
                ("botseat stop | start", "Stop / start services"),
                ("botseat setup", "Change access mode, address or port"),
                ("botseat update", "Upgrade to a newer release"),
                ("botseat doctor", "Diagnose common problems"),
                ("botseat uninstall", "Remove BotSeat"),
                ("botseat help", "List all commands"),
            ] {
                out.push_str(&format!("  {cmd:<22} {desc}\n"));
            }
        }
        Language::ZhCn => {
            out.push_str(&format!(
                "{SYM_DONE} BotSeat {} 安装完成，服务已启动并通过健康检查。\n\n",
                s.version
            ));
            out.push_str(&format!("  访问地址    {}\n", s.access_url));
            out.push_str(&format!("  安装目录    {}\n", s.root.display()));
            out.push_str(&format!("  运行方式    {runtime_zh}\n"));
            if let Some(p) = &s.log_path {
                out.push_str(&format!("  安装日志    {}\n", p.display()));
            }
            out.push_str("\n后续步骤：\n");
            out.push_str(&format!(
                "  1. 在浏览器中打开 {} ，或在 BotSeat 桌面端/移动端的“连接服务器”中填写该地址。\n",
                s.access_url
            ));
            out.push_str(
                "  2. 首次访问会引导创建所有者（管理员）账号，请尽快完成：第一个创建的账号即为所有者。\n",
            );
            out.push_str("  3. 在设置中配置模型服务商，然后创建第一个机器人。\n");
            if remote {
                out.push_str(&format!(
                    "  4. 若其他设备无法访问，请在本机防火墙/云安全组中放行 TCP {} 端口。\n",
                    s.api_port
                ));
                out.push_str(
                    "  5. 当前为 HTTP 明文传输；如需在可信内网之外访问，请在前端配置带 HTTPS 的 nginx 或 Caddy 反向代理。\n",
                );
            } else {
                out.push_str(
                    "  4. 当前仅监听 127.0.0.1；如需局域网访问，可稍后执行 `botseat setup` 修改访问模式。\n",
                );
            }
            out.push_str("\n常用命令：\n");
            for (cmd, desc) in [
                ("botseat status", "查看服务状态"),
                ("botseat logs -f", "实时查看服务日志"),
                ("botseat restart", "重启服务"),
                ("botseat stop | start", "停止 / 启动服务"),
                ("botseat setup", "修改访问模式、地址或端口"),
                ("botseat update", "升级到新版本"),
                ("botseat doctor", "诊断常见问题"),
                ("botseat uninstall", "卸载 BotSeat"),
                ("botseat help", "查看全部命令"),
            ] {
                out.push_str(&format!("  {cmd:<22} {desc}\n"));
            }
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(mode: &str) -> InstallSummary {
        InstallSummary {
            version: "0.1.0-beta.8".to_owned(),
            root: PathBuf::from("/root/.botseat"),
            engine: "external".to_owned(),
            sandbox: "docker".to_owned(),
            project: Some("botseat".to_owned()),
            access_url: "http://10.255.0.46:8787".to_owned(),
            access_mode: mode.to_owned(),
            api_port: 8787,
            log_path: Some(PathBuf::from("/root/.botseat/logs/install-x.log")),
        }
    }

    #[test]
    fn guidance_is_localized_and_mentions_url_log_and_firewall() {
        let en = render_install_guidance(Language::En, &summary("lan"));
        assert!(en.contains("Installed BotSeat 0.1.0-beta.8"));
        assert!(en.contains("http://10.255.0.46:8787"));
        assert!(en.contains("install-x.log"));
        assert!(en.contains("TCP 8787"));
        assert!(en.contains("botseat status"));

        let zh = render_install_guidance(Language::ZhCn, &summary("lan"));
        assert!(zh.contains("安装完成"));
        assert!(zh.contains("安装日志"));
        assert!(zh.contains("放行 TCP 8787"));
        assert!(!zh.contains("Next steps"));

        let local = render_install_guidance(Language::ZhCn, &summary("local"));
        assert!(local.contains("botseat setup"));
        assert!(!local.contains("放行 TCP"));
    }

    #[test]
    fn truncate_tail_respects_char_boundaries() {
        let s = "安装日志abc";
        let t = truncate_tail(s, 4);
        assert!(s.ends_with(t));
        assert!(t.len() <= 4);
    }
}
