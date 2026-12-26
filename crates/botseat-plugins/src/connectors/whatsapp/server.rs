//! Concurrent newline-delimited stdio JSON-RPC 2.0 MCP server for `botseat-connector whatsapp`
//! (`Spec 010.5`, `FP-101`).
//!
//! Spawns each `tools/call` on an independent Tokio task so a 20-second `whatsapp_poll_events`
//! long-poll NEVER blocks `list_chats`, `send_text`, `connection_status`, or `whatsapp_link_status`.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

use botseat_core::CoreError;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::connectors::whatsapp::account::WhatsAppAccount;
use crate::connectors::whatsapp::inbound_events::WhatsAppInboundEvents;
use crate::connectors::whatsapp::process::{RealWacliProcess, WhatsAppSettings, prepare_store};
use crate::connectors::whatsapp::release::ensure_whatsapp_runtime;
use crate::connectors::whatsapp::tools::{
    PagedResultStore, dispatch_whatsapp_tool, whatsapp_tool_descriptors,
};

/// Entrypoint for `botseat-connector whatsapp`.
pub async fn run_whatsapp_stdio_server(cli_args: &[String]) -> Result<(), CoreError> {
    #[cfg(unix)]
    // SAFETY: setting process umask to 0077 ensures all newly created files are owner-only.
    unsafe {
        libc::umask(0o077);
    }

    let mut read_only_arg: Option<String> = None;
    let mut max_messages_arg: Option<String> = None;
    let mut i = 0;
    while i < cli_args.len() {
        match cli_args[i].as_str() {
            "--read-only" => {
                if let Some(v) = cli_args.get(i + 1) {
                    read_only_arg = Some(v.clone());
                    i += 2;
                    continue;
                }
            }
            "--max-messages" => {
                if let Some(v) = cli_args.get(i + 1) {
                    max_messages_arg = Some(v.clone());
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let env_map: BTreeMap<String, String> = std::env::vars().collect();
    let home = env_map
        .get("HOME")
        .or_else(|| env_map.get("USERPROFILE"))
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let settings = WhatsAppSettings::from_env(
        &env_map,
        &home,
        read_only_arg.as_deref(),
        max_messages_arg.as_deref(),
    )?;
    prepare_store(&settings)?;
    // macOS has no parent-death signal: reclaim a `wacli` orphaned by a killed connector.
    crate::process_guard::reap_orphaned_wacli(&settings.store).await;

    let runtime_root = env_map
        .get("BOTSEAT_PLUGIN_RUNTIME_DIR")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache/botseat"));
    let launch = ensure_whatsapp_runtime(&runtime_root).await?;
    let backend = Arc::new(RealWacliProcess::new(launch, settings.clone()));
    let inbound = Arc::new(WhatsAppInboundEvents::start(&settings.store).await?);
    let account = WhatsAppAccount::new(backend, settings, Some(inbound));

    // Kick off background sync asynchronously so MCP `initialize` responds immediately
    // without blocking on `wacli auth status` during startup.
    let acct_init = Arc::clone(&account);
    tokio::spawn(async move {
        let _ = acct_init.initialize().await;
    });

    let res = serve_whatsapp_over_stdio(Arc::clone(&account)).await;
    account.close().await;
    res
}

/// Serve JSON-RPC 2.0 MCP over stdin/stdout with concurrent request execution.
pub async fn serve_whatsapp_over_stdio(account: Arc<WhatsAppAccount>) -> Result<(), CoreError> {
    let results = Arc::new(PagedResultStore::default());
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

                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or("").to_owned();
                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                // Notifications (no id) require no response
                if req.get("id").is_none() {
                    continue;
                }

                let acct_clone = Arc::clone(&account);
                let res_clone = Arc::clone(&results);
                let tx_clone = out_tx.clone();

                tokio::spawn(async move {
                    let resp = match method.as_str() {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "serverInfo": {
                                    "name": "botseat-whatsapp",
                                    "version": "1.0.13",
                                },
                                "capabilities": { "tools": {} }
                            }
                        }),
                        "tools/list" => {
                            let tools = whatsapp_tool_descriptors(
                                acct_clone.settings.read_only,
                                acct_clone.inbound_events.is_some(),
                            );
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
                            match dispatch_whatsapp_tool(&acct_clone, &res_clone, tool_name, &args).await {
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
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), writer_task).await;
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
