//! Concurrent newline-delimited stdio JSON-RPC 2.0 MCP server for `botseat-connector signal`
//! (`Spec 010.7`).
//!
//! Spawns every `tools/call` on an independent Tokio task so a 20-second `signal_poll_events`
//! long-poll never blocks `list_messages`, `list_contacts`, `send_message`, or `signal_status`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::plugin_triggers::plugin_account_key;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::connectors::signal::inbound_events::SignalInboundEvents;
use crate::connectors::signal::release::resolve_signal_launch_spec;
use crate::connectors::signal::rpc::{RealSignalRpc, SignalRpcBackend, SignalRpcFactory};
use crate::connectors::signal::service::SignalService;
use crate::connectors::signal::store::SignalStore;
use crate::connectors::signal::tools::{dispatch_signal_tool, signal_tool_descriptors};

/// Entrypoint for `botseat-connector signal` and `botseat-daemon connector signal`.
pub async fn run_signal_stdio_server(_cli_args: &[String]) -> Result<(), CoreError> {
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }

    let env_map: BTreeMap<String, String> = std::env::vars().collect();
    let home = env_map
        .get("HOME")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    let account_id = env_map
        .get("BOTSEAT_PLUGIN_ACCOUNT_ID")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_owned());
    let account_key = plugin_account_key(&account_id);

    let state_dir = env_map
        .get("BOTSEAT_PLUGIN_STATE_DIR")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share/botseat/signal").join(&account_key));

    fs::create_dir_all(&state_dir)
        .map_err(|e| CoreError::unavailable("signal_state_dir_io", e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700));
    }

    let runtime_state_root = env_map
        .get("BOTSEAT_PLUGIN_RUNTIME_DIR")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| {
            state_dir
                .parent()
                .and_then(|p| p.parent())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cache/botseat"))
        });

    let launch_spec = resolve_signal_launch_spec(&env_map, &runtime_state_root).await?;
    let store = Arc::new(SignalStore::open(&state_dir)?);
    let inbound = Arc::new(SignalInboundEvents::open(&state_dir)?);

    let state_dir_for_rpc = state_dir.clone();
    let rpc_factory: SignalRpcFactory = Arc::new(move |on_receive| {
        let rpc = RealSignalRpc::spawn(&launch_spec, &state_dir_for_rpc, on_receive)?;
        Ok(rpc as Arc<dyn SignalRpcBackend>)
    });

    let service = SignalService::new(store, inbound, account_key, rpc_factory);

    // Connect asynchronously so MCP `initialize` responds immediately while JVM boots.
    let svc_bg = Arc::clone(&service);
    tokio::spawn(async move {
        let _ = svc_bg.connect().await;
    });

    let res = serve_signal_over_stdio(Arc::clone(&service)).await;
    service.close().await;
    res
}

/// Serve concurrent JSON-RPC 2.0 MCP over stdin/stdout for `service`.
pub async fn serve_signal_over_stdio(service: Arc<SignalService>) -> Result<(), CoreError> {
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

    let mut sig_fut = spawn_signal_watcher();

    loop {
        tokio::select! {
            _ = &mut sig_fut => break,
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

                let svc_clone = Arc::clone(&service);
                let tx_clone = out_tx.clone();
                tokio::spawn(async move {
                    let resp = match method.as_str() {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "serverInfo": {
                                    "name": "botseat-signal",
                                    "version": env!("CARGO_PKG_VERSION"),
                                },
                                "capabilities": { "tools": {} }
                            }
                        }),
                        "ping" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {}
                        }),
                        "tools/list" => {
                            let tools = signal_tool_descriptors();
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "tools": tools }
                            })
                        }
                        "tools/call" => {
                            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
                            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                            match dispatch_signal_tool(&svc_clone, name, &args).await {
                                Ok(res_obj) => json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": res_obj
                                }),
                                Err(err) => {
                                    if err.code() == "plugin_tool_not_found" {
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "error": {
                                                "code": -32601,
                                                "message": err.message()
                                            }
                                        })
                                    } else {
                                        json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "content": [{ "type": "text", "text": err.message() }],
                                                "isError": true
                                            }
                                        })
                                    }
                                }
                            }
                        }
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32601,
                                "message": format!("Method '{method}' not found")
                            }
                        }),
                    };
                    let _ = tx_clone.send(resp.to_string());
                });
            }
        }
    }

    drop(out_tx);
    let _ = writer_task.await;
    Ok(())
}

fn spawn_signal_watcher() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    #[cfg(unix)]
    {
        Box::pin(async {
            use tokio::signal::unix::{SignalKind, signal};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            let mut sigint = signal(SignalKind::interrupt()).ok();
            tokio::select! {
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
                _ = async {
                    if let Some(ref mut s) = sigint {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
        })
    }
    #[cfg(not(unix))]
    {
        Box::pin(async {
            let _ = tokio::signal::ctrl_c().await;
        })
    }
}
