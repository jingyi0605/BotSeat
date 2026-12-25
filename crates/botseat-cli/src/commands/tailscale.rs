//! Tailscale private HTTPS Serve commands (`botseat tailscale enable|status|disable`, `FP-015`).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::args::{TailscaleCommand, TailscaleSubcommand};
use crate::commands::CommandContext;
use crate::compose::ComposeProject;
use crate::config::atomic::write_atomic_0600;
use crate::config::env::{read_env_file, write_env_file};
use crate::config::manifest::{EngineKind, InstallationManifest};
use crate::engine::provider_for_kind;
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::network::readiness::probe_public_readiness;
use crate::network::tailscale::{
    RouteOwnership, TailscaleRoutesLedger, create_private_serve_route, inspect_tailscale_serve,
    new_managed_route, query_tailscale_node, remove_private_serve_route,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleStatusSnapshot {
    pub schema_version: u32,
    pub online: bool,
    pub dns_name: String,
    pub https_cert_enabled: bool,
    pub https_port: u16,
    pub public_url: String,
    pub ownership: RouteOwnership,
    pub funnel_detected: bool,
    pub healthy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

pub async fn run(ctx: &CommandContext, cmd: &TailscaleCommand) -> CliResult<String> {
    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let mut file_env = read_env_file(&ctx.paths.env_file())?;
    let api_port: u16 = file_env
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let target_url = format!("http://127.0.0.1:{api_port}");

    match &cmd.action {
        TailscaleSubcommand::Enable { https_port, json } => {
            if manifest.engine.kind != EngineKind::External {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    "`botseat tailscale enable` is only supported on `external` Docker installations.",
                ));
            }
            if manifest
                .owner_username
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    "Owner onboarding must be completed before enabling Tailscale HTTPS.",
                ));
            }
            let port = https_port.unwrap_or(443);
            if port == 0 {
                return Err(CliError::invalid_input("--https-port must be in 1..65535"));
            }

            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "tailscale-enable")?;

            let node = query_tailscale_node(ctx.runner.as_ref())?;
            if !node.online {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    "Tailscale node is offline. Run `tailscale up` and retry.",
                ));
            }
            if !node.https_cert_enabled {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    "Tailscale HTTPS certificates are not enabled for this tailnet. Enable HTTPS in the Tailscale admin console.",
                ));
            }

            let insp =
                inspect_tailscale_serve(ctx.runner.as_ref(), &node.dns_name, port, &target_url)?;
            if insp.funnel_enabled {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    "Tailscale Funnel (`AllowFunnel`) is active. BotSeat strictly forbids public Funnel exposure; disable Funnel first.",
                ));
            }
            if insp.foreground_active {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    "An active foreground `tailscale serve` session conflicts with BotSeat background Serve configuration.",
                ));
            }
            if insp.has_conflict {
                return Err(CliError::new(
                    DeployErrorCode::TailscaleError,
                    format!(
                        "Conflicting Tailscale Serve route already exists on {}:{} -> {:?}; refusing to overwrite.",
                        node.dns_name, port, insp.existing_target
                    ),
                ));
            }

            let old_env_bytes = std::fs::read(ctx.paths.env_file()).ok();
            let old_ledger =
                TailscaleRoutesLedger::read_optional(&ctx.paths.tailscale_routes_file())?;
            let reused_existing = insp.existing_target.is_some();

            let public_url = if port == 443 {
                format!("https://{}", node.dns_name)
            } else {
                format!("https://{}:{port}", node.dns_name)
            };

            let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
            let project = ComposeProject::from_installation(&ctx.paths, &manifest);

            let enable_res: CliResult<()> = async {
                if !reused_existing {
                    create_private_serve_route(ctx.runner.as_ref(), port, &target_url)?;
                }

                let mut ledger = old_ledger.clone();
                ledger
                    .routes
                    .retain(|r| !(r.dns_name == node.dns_name && r.https_port == port));
                ledger.routes.push(new_managed_route(
                    &node.dns_name,
                    port,
                    &target_url,
                    !reused_existing,
                ));
                ledger.write(&ctx.paths.tailscale_routes_file())?;

                file_env.insert("BOTSEAT_ACCESS_MODE".to_owned(), "tailscale".to_owned());
                file_env.insert("BOTSEAT_BIND_HOST".to_owned(), "127.0.0.1".to_owned());
                file_env.insert(
                    "BOTSEAT_VIEWER_BIND_HOST".to_owned(),
                    "127.0.0.1".to_owned(),
                );
                file_env.insert("BOTSEAT_PUBLIC_URL".to_owned(), public_url.clone());
                file_env.insert("BOTSEAT_TAILSCALE_HTTPS_PORT".to_owned(), port.to_string());
                write_env_file(&ctx.paths.env_file(), &file_env)?;

                let up = project.up(provider.as_ref(), ctx.runner.as_ref())?;
                if !up.success() {
                    return Err(CliError::new(
                        DeployErrorCode::TailscaleError,
                        format!(
                            "Failed to apply Tailscale access mode to stack: {}",
                            up.stderr.trim()
                        ),
                    ));
                }

                if ctx
                    .env
                    .get("BOTSEAT_SKIP_PUBLIC_READINESS")
                    .map(String::as_str)
                    != Some("1")
                {
                    let probe_target = ctx
                        .env
                        .get("BOTSEAT_TAILSCALE_PROBE_URL")
                        .cloned()
                        .unwrap_or_else(|| public_url.clone());
                    let rep = probe_public_readiness(&probe_target, Duration::from_secs(5)).await;
                    if !(rep.dns_ok && rep.tls_ok && rep.health_ok) {
                        return Err(CliError::new(
                            DeployErrorCode::TailscaleError,
                            rep.error.unwrap_or_else(|| {
                                "Tailscale HTTPS readiness verification failed.".to_owned()
                            }),
                        ));
                    }
                }
                Ok(())
            }
            .await;

            if let Err(err) = enable_res {
                // Full rollback: remove ONLY newly created route, restore old `.env`, ledger, and stack;
                // NEVER silently downgrade to HTTP.
                if !reused_existing {
                    let _ = remove_private_serve_route(ctx.runner.as_ref(), port);
                }
                let _ = old_ledger.write(&ctx.paths.tailscale_routes_file());
                if let Some(b) = old_env_bytes {
                    let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
                }
                let _ = project.up(provider.as_ref(), ctx.runner.as_ref());
                return Err(err);
            }

            let snap = TailscaleStatusSnapshot {
                schema_version: 1,
                online: true,
                dns_name: node.dns_name,
                https_cert_enabled: true,
                https_port: port,
                public_url: public_url.clone(),
                ownership: if reused_existing {
                    RouteOwnership::External
                } else {
                    RouteOwnership::Botseat
                },
                funnel_detected: false,
                healthy: true,
                issue: None,
            };

            if *json {
                Ok(serde_json::to_string_pretty(&snap)?)
            } else {
                Ok(format!(
                    "Tailscale private HTTPS enabled at {public_url} (Funnel disabled)."
                ))
            }
        }
        TailscaleSubcommand::Status { json } => {
            let port: u16 = file_env
                .get("BOTSEAT_TAILSCALE_HTTPS_PORT")
                .and_then(|s| s.parse().ok())
                .unwrap_or(443);
            let node = query_tailscale_node(ctx.runner.as_ref())?;
            let insp =
                inspect_tailscale_serve(ctx.runner.as_ref(), &node.dns_name, port, &target_url)?;
            let ledger = TailscaleRoutesLedger::read_optional(&ctx.paths.tailscale_routes_file())?;
            let managed_entry = ledger
                .routes
                .iter()
                .find(|r| r.dns_name == node.dns_name && r.https_port == port);

            let ownership = match (&insp.existing_target, managed_entry) {
                (None, _) => RouteOwnership::None,
                (Some(_), Some(m)) if m.created_by_botseat => RouteOwnership::Botseat,
                (Some(_), _) => RouteOwnership::External,
            };

            let public_url = if port == 443 {
                format!("https://{}", node.dns_name)
            } else {
                format!("https://{}:{port}", node.dns_name)
            };

            let access_is_ts =
                file_env.get("BOTSEAT_ACCESS_MODE").map(String::as_str) == Some("tailscale");
            let mut issue = None;
            if insp.funnel_enabled {
                issue = Some("Tailscale Funnel is enabled (forbidden by BotSeat).".to_owned());
            } else if insp.has_conflict {
                issue = Some(
                    "Tailscale Serve route points to a different target than BotSeat.".to_owned(),
                );
            } else if access_is_ts && ownership == RouteOwnership::None {
                issue = Some(
                    "Tailscale mode is configured in .env, but no active Serve route exists."
                        .to_owned(),
                );
            } else if !access_is_ts && ownership == RouteOwnership::Botseat {
                issue = Some("Residual BotSeat-managed Tailscale Serve route found while access mode is not tailscale.".to_owned());
            }

            let healthy = node.online && issue.is_none();
            let snap = TailscaleStatusSnapshot {
                schema_version: 1,
                online: node.online,
                dns_name: node.dns_name,
                https_cert_enabled: node.https_cert_enabled,
                https_port: port,
                public_url,
                ownership,
                funnel_detected: insp.funnel_enabled,
                healthy,
                issue: issue.clone(),
            };

            let rendered = if *json {
                serde_json::to_string_pretty(&snap)?
            } else {
                format!(
                    "Tailscale: {} | Online: {} | Ownership: {:?} | Funnel: {} | Healthy: {}",
                    snap.public_url,
                    snap.online,
                    snap.ownership,
                    snap.funnel_detected,
                    snap.healthy
                )
            };

            if issue.is_some() || !node.online {
                Err(CliError::new(DeployErrorCode::TailscaleError, rendered))
            } else {
                Ok(rendered)
            }
        }
        TailscaleSubcommand::Disable { json } => {
            ensure_no_pending_engine_recovery(&ctx.paths)?;
            let _lock = OperationLockGuard::acquire(&ctx.paths, "tailscale-disable")?;

            let port: u16 = file_env
                .get("BOTSEAT_TAILSCALE_HTTPS_PORT")
                .and_then(|s| s.parse().ok())
                .unwrap_or(443);
            let mut ledger =
                TailscaleRoutesLedger::read_optional(&ctx.paths.tailscale_routes_file())?;
            let mut preserved_external = false;
            let mut tampered_conflict = None;

            if let Some(entry) = ledger.routes.iter().find(|r| r.https_port == port).cloned() {
                if entry.created_by_botseat {
                    // Verify route has not been tampered with externally before removing!
                    if let Ok(insp) = inspect_tailscale_serve(
                        ctx.runner.as_ref(),
                        &entry.dns_name,
                        entry.https_port,
                        &entry.target_url,
                    ) {
                        if insp.has_conflict {
                            tampered_conflict = Some(format!(
                                "BotSeat-managed Tailscale route {}:{} was modified externally to {:?}; preserved without deletion.",
                                entry.dns_name, entry.https_port, insp.existing_target
                            ));
                        } else if insp.existing_target.is_some() {
                            remove_private_serve_route(ctx.runner.as_ref(), entry.https_port)?;
                        }
                    }
                    if tampered_conflict.is_none() {
                        ledger.routes.retain(|r| {
                            !(r.dns_name == entry.dns_name && r.https_port == entry.https_port)
                        });
                        ledger.write(&ctx.paths.tailscale_routes_file())?;
                    }
                } else {
                    // User-owned reused route: preserve untouched, only detach from ledger.
                    preserved_external = true;
                    ledger.routes.retain(|r| {
                        !(r.dns_name == entry.dns_name && r.https_port == entry.https_port)
                    });
                    ledger.write(&ctx.paths.tailscale_routes_file())?;
                }
            }

            file_env.insert("BOTSEAT_ACCESS_MODE".to_owned(), "local".to_owned());
            file_env.insert("BOTSEAT_BIND_HOST".to_owned(), "127.0.0.1".to_owned());
            file_env.insert(
                "BOTSEAT_VIEWER_BIND_HOST".to_owned(),
                "127.0.0.1".to_owned(),
            );
            file_env.remove("BOTSEAT_PUBLIC_URL");
            file_env.remove("BOTSEAT_TAILSCALE_HTTPS_PORT");
            write_env_file(&ctx.paths.env_file(), &file_env)?;

            // Recreate stack so worker picks up cleared public URL immediately.
            let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
            let project = ComposeProject::from_installation(&ctx.paths, &manifest);
            let _ = project.up(provider.as_ref(), ctx.runner.as_ref());

            if let Some(conflict_msg) = tampered_conflict {
                return Err(CliError::new(DeployErrorCode::TailscaleError, conflict_msg));
            }

            let payload = serde_json::json!({
                "schemaVersion": 1,
                "disabled": true,
                "preservedExternalRoute": preserved_external,
            });
            if *json {
                Ok(serde_json::to_string_pretty(&payload)?)
            } else if preserved_external {
                Ok("Tailscale mode disabled; existing user-owned Tailscale Serve route was preserved.".to_owned())
            } else {
                Ok("Tailscale private HTTPS disabled and self-managed route removed.".to_owned())
            }
        }
    }
}
