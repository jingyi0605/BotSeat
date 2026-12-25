//! Managed-engine login autostart (`botseat autostart status|set`, `FP-014`).

use std::path::PathBuf;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::args::{AutostartCommand, AutostartSubcommand};
use crate::commands::CommandContext;
use crate::config::atomic::write_atomic_0600;
use crate::config::manifest::{AutostartSetting, EngineKind, InstallationManifest};
use crate::errors::{CliError, CliResult};
use crate::process::CommandSpec;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAutostartStatus {
    pub schema_version: u32,
    pub engine_kind: EngineKind,
    pub service_supported: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub async fn run(ctx: &CommandContext, cmd: &AutostartCommand) -> CliResult<String> {
    let mut manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let supported = manifest.engine.kind.supports_autostart();

    match &cmd.action {
        AutostartSubcommand::Status { json } => {
            let enabled = supported
                && manifest
                    .autostart
                    .as_ref()
                    .map(|a| a.enabled)
                    .unwrap_or(true);
            let status = LocalAutostartStatus {
                schema_version: 1,
                engine_kind: manifest.engine.kind,
                service_supported: supported,
                enabled,
                detail: if supported {
                    None
                } else {
                    Some(
                        "External Docker engine autostart is managed by Docker Engine/Desktop rather than BotSeat CLI."
                            .to_owned(),
                    )
                },
            };
            if *json {
                Ok(serde_json::to_string_pretty(&status)?)
            } else {
                Ok(format!(
                    "Autostart supported: {} | Enabled: {}{}",
                    status.service_supported,
                    status.enabled,
                    status
                        .detail
                        .as_deref()
                        .map(|d| format!(" ({d})"))
                        .unwrap_or_default()
                ))
            }
        }
        AutostartSubcommand::Set { enabled, json } => {
            if !supported {
                return Err(CliError::invalid_input(
                    "Autostart management is only supported for managed engines (Lima / WSL2); external Docker manages its own startup.",
                ));
            }

            if ctx.manage_os_services {
                match manifest.engine.kind {
                    EngineKind::ManagedLima => {
                        configure_macos_launch_agent(ctx, *enabled)?;
                    }
                    EngineKind::ManagedWsl => {
                        configure_windows_task(ctx, *enabled)?;
                    }
                    EngineKind::Native => {
                        apply_native_autostart(ctx, *enabled)?;
                    }
                    EngineKind::External => {}
                }
            }

            manifest.autostart = Some(AutostartSetting { enabled: *enabled });
            manifest.updated_at = Utc::now().to_rfc3339();
            manifest.write(&ctx.paths.manifest_file())?;

            let status = LocalAutostartStatus {
                schema_version: 1,
                engine_kind: manifest.engine.kind,
                service_supported: true,
                enabled: *enabled,
                detail: None,
            };
            if *json {
                Ok(serde_json::to_string_pretty(&status)?)
            } else {
                Ok(format!(
                    "Managed engine autostart {}.",
                    if *enabled { "enabled" } else { "disabled" }
                ))
            }
        }
    }
}

fn configure_macos_launch_agent(ctx: &CommandContext, enabled: bool) -> CliResult<()> {
    let home = ctx.env.get("HOME").cloned().unwrap_or_default();
    if home.is_empty() {
        return Ok(());
    }
    let plist_path =
        PathBuf::from(home).join("Library/LaunchAgents/com.botseat.managed-engine.plist");
    if enabled {
        let exe = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("botseat"))
            .display()
            .to_string();
        let dir = ctx.paths.root.display().to_string();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.botseat.managed-engine</string>
  <key>ProgramArguments</key><array><string>{exe}</string><string>--dir</string><string>{dir}</string><string>engine</string><string>start</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#
        );
        write_atomic_0600(&plist_path, plist.as_bytes())?;
        let _ = ctx.runner.run(&CommandSpec::new("launchctl").args([
            "load",
            "-w",
            &plist_path.display().to_string(),
        ]));
    } else if plist_path.is_file() {
        let _ = ctx.runner.run(&CommandSpec::new("launchctl").args([
            "unload",
            "-w",
            &plist_path.display().to_string(),
        ]));
        let _ = std::fs::remove_file(&plist_path);
    }
    Ok(())
}

fn configure_windows_task(ctx: &CommandContext, enabled: bool) -> CliResult<()> {
    if enabled {
        let exe = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("botseat.exe"))
            .display()
            .to_string();
        let dir = ctx.paths.root.display().to_string();
        let _ = ctx.runner.run(&CommandSpec::new("schtasks.exe").args([
            "/Create",
            "/TN",
            "BotSeat-ManagedEngine",
            "/SC",
            "ONLOGON",
            "/TR",
            &format!("\"{exe}\" --dir \"{dir}\" engine start"),
            "/F",
        ]));
    } else {
        let _ = ctx.runner.run(&CommandSpec::new("schtasks.exe").args([
            "/Delete",
            "/TN",
            "BotSeat-ManagedEngine",
            "/F",
        ]));
    }
    Ok(())
}

pub(crate) fn apply_native_autostart(ctx: &CommandContext, enabled: bool) -> CliResult<()> {
    if !ctx.manage_os_services {
        return Ok(());
    }
    if cfg!(target_os = "macos") {
        configure_macos_native_launch_agent(ctx, enabled)?;
    } else if cfg!(target_os = "windows") {
        configure_windows_native_task(ctx, enabled)?;
    }
    Ok(())
}

fn configure_macos_native_launch_agent(ctx: &CommandContext, enabled: bool) -> CliResult<()> {
    let home = ctx.env.get("HOME").cloned().unwrap_or_default();
    if home.is_empty() {
        return Ok(());
    }
    let plist_path =
        PathBuf::from(home).join("Library/LaunchAgents/com.botseat.native-daemon.plist");
    if enabled {
        let exe = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("botseat"))
            .display()
            .to_string();
        let dir = ctx.paths.root.display().to_string();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.botseat.native-daemon</string>
  <key>ProgramArguments</key><array><string>{exe}</string><string>--dir</string><string>{dir}</string><string>start</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#
        );
        write_atomic_0600(&plist_path, plist.as_bytes())?;
        let _ = ctx.runner.run(&CommandSpec::new("launchctl").args([
            "load",
            "-w",
            &plist_path.display().to_string(),
        ]));
    } else if plist_path.is_file() {
        let _ = ctx.runner.run(&CommandSpec::new("launchctl").args([
            "unload",
            "-w",
            &plist_path.display().to_string(),
        ]));
        let _ = std::fs::remove_file(&plist_path);
    }
    Ok(())
}

fn configure_windows_native_task(ctx: &CommandContext, enabled: bool) -> CliResult<()> {
    if enabled {
        let exe = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("botseat.exe"))
            .display()
            .to_string();
        let dir = ctx.paths.root.display().to_string();
        let _ = ctx.runner.run(&CommandSpec::new("schtasks.exe").args([
            "/Create",
            "/TN",
            "BotSeat-NativeDaemon",
            "/SC",
            "ONLOGON",
            "/TR",
            &format!("\"{exe}\" --dir \"{dir}\" start"),
            "/F",
        ]));
    } else {
        let _ = ctx.runner.run(&CommandSpec::new("schtasks.exe").args([
            "/Delete",
            "/TN",
            "BotSeat-NativeDaemon",
            "/F",
        ]));
    }
    Ok(())
}
