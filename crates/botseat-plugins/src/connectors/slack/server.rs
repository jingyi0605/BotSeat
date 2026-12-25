//! Concurrent newline-delimited stdio JSON-RPC 2.0 MCP server for
//! `botseat-connector slack-stealth` (`Spec 010.8`).
//!
//! Spawns each `tools/call` on its own Tokio task so 20-second `slack_poll_events`
//! long-polls NEVER block normal Slack tool invocations.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use botseat_core::CoreError;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::connectors::slack::client::{SlackApiClient, validate_slack_credentials};
use crate::connectors::slack::inbound_events::SlackInboundEvents;
use crate::connectors::slack::tools::{SlackAccount, dispatch_slack_tool, slack_tool_descriptors};
use crate::connectors::slack::watcher::spawn_slack_watcher;

/// Entrypoint for `botseat-connector slack-stealth` / `botseat-daemon connector slack-stealth`.
pub async fn run_slack_stdio_server(_cli_args: &[String]) -> Result<(), CoreError> {
    #[cfg(unix)]
    // SAFETY: setting process umask to 0077 ensures all newly created state files are owner-only.
    unsafe {
        libc::umask(0o077);
    }

    let env_map: BTreeMap<String, String> = std::env::vars().collect();
    let raw_xoxc = env_map
        .get("SLACK_MCP_XOXC_TOKEN")
        .or_else(|| env_map.get("SLACK_BROWSER_TOKEN"))
        .map(String::as_str)
        .unwrap_or("");
    let raw_xoxd = env_map
        .get("SLACK_MCP_XOXD_TOKEN")
        .or_else(|| env_map.get("SLACK_SESSION_COOKIE"))
        .map(String::as_str)
        .unwrap_or("");
    let creds = validate_slack_credentials(raw_xoxc, raw_xoxd)?;

    let read_only = env_map
        .get("SLACK_READ_ONLY")
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let poll_interval = if let Some(ms) = env_map
        .get("SLACK_WATCH_POLL_MS")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&ms| ms >= 50)
    {
        Duration::from_millis(ms)
    } else {
        let secs = env_map
            .get("SLACK_WATCH_POLL_SECONDS")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(15)
            .clamp(5, 120);
        Duration::from_secs(secs)
    };
    let api_base = env_map
        .get("SLACK_API_BASE_URL")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let connection_id = env_map
        .get("BOTSEAT_PLUGIN_ACCOUNT_ID")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "slack-default".to_owned());
    let state_dir = env_map
        .get("BOTSEAT_PLUGIN_STATE_DIR")
        .map(|s| PathBuf::from(s.trim()))
        .unwrap_or_else(|| std::env::temp_dir().join("botseat-slack-state"));

    let client = SlackApiClient::new(creds, api_base)?;
    let inbound = Arc::new(SlackInboundEvents::open(&state_dir)?);
    let watcher = spawn_slack_watcher(
        client.clone(),
        Arc::clone(&inbound),
        state_dir,
        poll_interval,
    );
    let account = SlackAccount::new(connection_id, read_only, client, inbound, watcher);

    let res = serve_slack_over_stdio(Arc::clone(&account)).await;
    account.close();
    res
}

/// Serve JSON-RPC 2.0 MCP over stdin/stdout with concurrent request dispatch.
pub async fn serve_slack_over_stdio(account: Arc<SlackAccount>) -> Result<(), CoreError> {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();

    let writer_task = tokio::task::spawn_blocking(move || {
        let mut stdout = std::io::stdout();
        while let Some(mut line) = out_rx.blocking_recv() {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if stdout.write_all(line.as_bytes()).is_err() || stdout.flush().is_err() {
                break;
            }
        }
    });

    let (in_tx, mut in_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if in_tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut sigterm_fut = spawn_signal_watcher();

    loop {
        tokio::select! {
            _ = &mut sigterm_fut => {
                break;
            }
            maybe_line = in_rx.recv() => {
                let Some(line) = maybe_line else {
                    break;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let req: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = out_tx.send(json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": { "code": -32700, "message": format!("Parse error: {e}") }
                        }).to_string());
                        continue;
                    }
                };

                if req.get("id").is_none() {
                    continue;
                }
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                let acct_clone = Arc::clone(&account);
                let tx_clone = out_tx.clone();

                tokio::spawn(async move {
                    let resp = match method.as_str() {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "serverInfo": {
                                    "name": "botseat-slack-stealth",
                                    "version": "1.0.0",
                                },
                                "capabilities": { "tools": {} }
                            }
                        }),
                        "tools/list" => {
                            let tools = slack_tool_descriptors(acct_clone.read_only);
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "tools": tools }
                            })
                        }
                        "tools/call" => {
                            let tool_name = params
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let args = params
                                .get("arguments")
                                .cloned()
                                .unwrap_or_else(|| json!({}));
                            match dispatch_slack_tool(&acct_clone, tool_name, &args).await {
                                Ok(result) => json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": result,
                                }),
                                Err(err) if err.code() == "plugin_tool_not_found" => json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32601, "message": err.message() }
                                }),
                                Err(err) => json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "isError": true,
                                        "content": [{ "type": "text", "text": err.message() }]
                                    }
                                }),
                            }
                        }
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": format!("Method '{method}' not found") }
                        }),
                    };
                    let _ = tx_clone.send(resp.to_string());
                });
            }
        }
    }

    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer_task).await;
    Ok(())
}

fn spawn_signal_watcher() -> tokio::sync::oneshot::Receiver<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            let mut sigint = signal(SignalKind::interrupt()).ok();
            match (sigterm.as_mut(), sigint.as_mut()) {
                (Some(t), Some(i)) => {
                    tokio::select! {
                        _ = t.recv() => {}
                        _ = i.recv() => {}
                    }
                }
                (Some(t), None) => {
                    let _ = t.recv().await;
                }
                (None, Some(i)) => {
                    let _ = i.recv().await;
                }
                (None, None) => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let _ = tx.send(());
    });
    rx
}
