//! Multiplexed native Rust stdio MCP binary: `botseat-connector <plugin-key>` (`P0-3`).
//!
//! Speaks newline-delimited JSON-RPC 2.0 (`initialize`, `tools/list`, `tools/call`) on stdin/stdout,
//! dispatching directly to the real built-in connector implementations in `botseat_plugins::connectors`.

use std::io::{self, BufRead, Write};

use botseat_plugins::connectors::dispatcher::{
    builtin_connector_tools, dispatch_builtin_connector_tool,
};
use serde_json::{Value, json};

#[tokio::main]
async fn main() {
    let plugin_key = match std::env::args().nth(1) {
        Some(k) if !k.trim().is_empty() => k,
        _ => {
            eprintln!("Usage: botseat-connector <plugin-key>");
            std::process::exit(2);
        }
    };

    if plugin_key == "whatsapp" {
        let extra_args: Vec<String> = std::env::args().skip(2).collect();
        if let Err(err) =
            botseat_plugins::connectors::whatsapp::run_whatsapp_stdio_server(&extra_args).await
        {
            eprintln!("{}", err.message());
            std::process::exit(1);
        }
        return;
    }

    if plugin_key == "signal" {
        let extra_args: Vec<String> = std::env::args().skip(2).collect();
        if let Err(err) =
            botseat_plugins::connectors::signal::run_signal_stdio_server(&extra_args).await
        {
            eprintln!("{}", err.message());
            std::process::exit(1);
        }
        return;
    }

    if plugin_key == "slack-stealth" {
        let extra_args: Vec<String> = std::env::args().skip(2).collect();
        if let Err(err) =
            botseat_plugins::connectors::slack::run_slack_stdio_server(&extra_args).await
        {
            eprintln!("{}", err.message());
            std::process::exit(1);
        }
        return;
    }

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else { break };
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(stdout, "{err_resp}");
                let _ = stdout.flush();
                continue;
            }
        };

        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "serverInfo": {
                        "name": format!("botseat-connector:{plugin_key}"),
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": { "tools": {} }
                }
            }),
            "tools/list" => match builtin_connector_tools(&plugin_key) {
                Ok(tools) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": tools }
                }),
                Err(e) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": e.message() }
                }),
            },
            "tools/call" => {
                let tool_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let empty = json!({});
                match dispatch_builtin_connector_tool(&plugin_key, tool_name, &args, &empty, &empty)
                    .await
                {
                    Ok(val) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": val,
                            "isError": false
                        }
                    }),
                    Err(e) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": if e.http_status() == 404 { -32601 } else { -32000 },
                            "message": format!("{}: {}", e.code(), e.message())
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

        if writeln!(stdout, "{resp}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
}
