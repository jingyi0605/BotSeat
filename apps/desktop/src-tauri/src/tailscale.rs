use std::collections::HashMap;
use std::time::Duration;

use tauri::{State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::local_deploy::{CliCommandOutcome, LocalDeployManager};
use crate::window::ensure_main_window;

/// Builds Tailscale CLI arguments for Spec 003 `botseat tailscale ... --json`.
/// Strictly forbids Tailscale Funnel — only private tailnet Serve is ever permitted (`FP-100`).
/// Accepts any valid TCP port `1..=65535` matching Spec 003 CLI contract.
pub fn build_tailscale_args(
    action: &str,
    https_port: Option<u16>,
    allow_funnel_attempt: bool,
) -> DesktopResult<Vec<String>> {
    if allow_funnel_attempt {
        return Err(DesktopError::new(
            "TAILSCALE_FUNNEL_FORBIDDEN",
            "Tailscale Funnel (public internet exposure) is strictly forbidden in BotSeat desktop",
        ));
    }

    match action {
        "status" => Ok(vec![
            "tailscale".to_string(),
            "status".to_string(),
            "--json".to_string(),
        ]),
        "enable" => {
            let mut args = vec!["tailscale".to_string(), "enable".to_string()];
            if let Some(port) = https_port {
                if port == 0 {
                    return Err(DesktopError::invalid_input(
                        "Tailscale Serve HTTPS port must be between 1 and 65535",
                    ));
                }
                args.push("--https-port".to_string());
                args.push(port.to_string());
            }
            args.push("--json".to_string());
            Ok(args)
        }
        "disable" => Ok(vec![
            "tailscale".to_string(),
            "disable".to_string(),
            "--json".to_string(),
        ]),
        other => Err(DesktopError::invalid_input(format!(
            "Unsupported tailscale action '{other}'"
        ))),
    }
}

/// Extracts structured `TailscaleStatusSnapshot` JSON even when CLI exits with code 2
/// (e.g. node offline or Funnel detected), where CLI writes the JSON payload to stderr/stdout.
fn enrich_tailscale_outcome(mut outcome: CliCommandOutcome) -> CliCommandOutcome {
    if outcome.json.is_none() {
        for candidate in [&outcome.stdout, &outcome.stderr] {
            if let Some(start) = candidate.find('{') {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&candidate[start..]) {
                    outcome.json = Some(val);
                    break;
                }
            }
        }
    }
    outcome
}

#[tauri::command]
pub async fn local_server_tailscale_status(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_tailscale_status")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let args = build_tailscale_args("status", None, false)?;
    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(30),
            None,
            None,
        )
        .await?;
    Ok(enrich_tailscale_outcome(outcome))
}

#[tauri::command]
pub async fn local_server_tailscale_enable(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
    https_port: Option<u16>,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_tailscale_enable")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;
    let args = build_tailscale_args("enable", https_port, false)?;
    // Generous 120s timeout so CLI stack apply + automatic rollback is never killed mid-flight
    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await?;
    Ok(enrich_tailscale_outcome(outcome))
}

#[tauri::command]
pub async fn local_server_tailscale_disable(
    window: WebviewWindow,
    manager: State<'_, LocalDeployManager>,
    server_url: String,
) -> DesktopResult<CliCommandOutcome> {
    ensure_main_window(&window, "local_server_tailscale_disable")?;
    let _meta = manager.verify_loopback_target(&server_url)?;
    let _guard = manager.try_acquire_mutation_lock()?;
    let args = build_tailscale_args("disable", None, false)?;
    let outcome = manager
        .run_cli(
            &args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_secs(120),
            None,
            None,
        )
        .await?;
    Ok(enrich_tailscale_outcome(outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn forbids_funnel_and_allows_cli_contract_ports() {
        let err = build_tailscale_args("enable", Some(443), true).unwrap_err();
        assert_eq!(err.code, "TAILSCALE_FUNNEL_FORBIDDEN");

        let args = build_tailscale_args("enable", Some(8443), false).unwrap();
        assert_eq!(
            args,
            vec!["tailscale", "enable", "--https-port", "8443", "--json"]
        );
        assert!(build_tailscale_args("enable", Some(9443), false).is_ok());
        assert!(build_tailscale_args("enable", Some(0), false).is_err());
    }

    #[test]
    fn parses_structured_tailscale_json_from_nonzero_exit_output() {
        let outcome = enrich_tailscale_outcome(CliCommandOutcome {
            ok: false,
            exit_code: 2,
            stdout: String::new(),
            stderr: r#"TAILSCALE_ERROR: {"online":false,"dnsName":"mac.ts.net","httpsCertEnabled":true,"httpsPort":443,"publicUrl":"https://mac.ts.net","ownership":"none","funnelDetected":false,"healthy":false,"issue":"Tailscale node is offline"}"#.to_string(),
            json: None,
        });
        let j = outcome.json.expect("must parse embedded JSON");
        assert_eq!(j["online"], false);
        assert_eq!(j["dnsName"], "mac.ts.net");
        assert_eq!(j["ownership"], "none");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn executes_tailscale_status_and_blocks_remote_server_url() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let script = dir.path().join("mock-cli.sh");
        fs::write(
            &script,
            "#!/bin/sh\necho '{\"schemaVersion\":1,\"online\":true,\"dnsName\":\"mac.tailnet.ts.net\",\"httpsCertEnabled\":true,\"httpsPort\":443,\"publicUrl\":\"https://mac.tailnet.ts.net\",\"ownership\":\"botseat\",\"funnelDetected\":false,\"healthy\":true}'\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = LocalDeployManager::new(dir.path().to_path_buf(), Some(script));
        assert!(
            mgr.verify_loopback_target("https://remote.botseat.dev")
                .is_err()
        );
        assert!(mgr.verify_loopback_target("http://127.0.0.1:8787").is_ok());

        let args = build_tailscale_args("status", None, false).unwrap();
        let res = mgr
            .run_cli(
                &args,
                None,
                Vec::new(),
                HashMap::new(),
                Duration::from_secs(5),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(res.ok);
        let json = res.json.unwrap();
        assert_eq!(json["online"], true);
        assert_eq!(json["ownership"], "botseat");
        assert_eq!(json["funnelDetected"], false);
    }
}
