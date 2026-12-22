//! Pure Rust WebSocket Chrome DevTools Protocol (CDP) client (`FP-050`).
//!
//! Discovers `webSocketDebuggerUrl` from `http://127.0.0.1:<port>/json/version` (or connects
//! directly to a `ws://` URL) and dispatches typed CDP JSON-RPC commands over `tokio-tungstenite`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

/// Standard Chromium launch arguments disabling QUIC and non-proxied WebRTC UDP leaks (`FP-050`).
pub fn chromium_launch_args(debug_port: u16, profile_dir: &std::path::Path) -> Vec<String> {
    chromium_launch_args_with_proxy(debug_port, profile_dir, None)
}

/// Chromium launch arguments optionally pinning all browser TCP & DNS traffic through the
/// local `BrowserTunnelClient` SOCKS5 proxy (e.g., `socks5://127.0.0.1:18791`) (`FP-050`, `FP-054`).
pub fn chromium_launch_args_with_proxy(
    debug_port: u16,
    profile_dir: &std::path::Path,
    socks5_proxy: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        format!("--remote-debugging-port={debug_port}"),
        "--remote-debugging-address=127.0.0.1".to_owned(),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-quic".to_owned(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned(),
        "--disable-background-networking".to_owned(),
    ];
    if let Some(proxy) = socks5_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(format!("--proxy-server={proxy}"));
        args.push("--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_owned());
    }
    args
}

/// Discover `webSocketDebuggerUrl` from a Chromium debug HTTP endpoint (`GET /json/version`).
pub async fn discover_debugger_ws_url(debug_http_base: &str) -> Result<String, String> {
    let url = format!("{}/json/version", debug_http_base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("CDP discovery request to '{url}' failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("CDP discovery returned HTTP {}", resp.status()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid /json/version JSON: {e}"))?;
    body.get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| "Missing webSocketDebuggerUrl in /json/version response".to_owned())
}

/// Discover a Page target `webSocketDebuggerUrl` from Chromium's `GET /json/list`
/// (creating a new tab via `PUT /json/new?about:blank` if no page exists yet, and falling
/// back to `/json/version` for minimal/mock endpoints).
pub async fn discover_page_debugger_ws_url(debug_http_base: &str) -> Result<String, String> {
    let base = debug_http_base.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))?;

    let list_url = format!("{base}/json/list");
    if let Ok(resp) = client.get(&list_url).send().await
        && resp.status().is_success()
        && let Ok(targets) = resp.json::<Vec<Value>>().await
    {
        for target in &targets {
            if target.get("type").and_then(|v| v.as_str()) == Some("page")
                && let Some(ws) = target.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
            {
                return Ok(ws.to_owned());
            }
        }
    }

    // Attempt to open an initial blank page target if Chromium started with 0 pages.
    let new_url = format!("{base}/json/new?about:blank");
    if let Ok(resp) = client.put(&new_url).send().await
        && resp.status().is_success()
        && let Ok(target) = resp.json::<Value>().await
        && let Some(ws) = target.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
    {
        return Ok(ws.to_owned());
    }

    discover_debugger_ws_url(debug_http_base).await
}

/// Active native WebSocket CDP session.
pub struct NativeCdpClient {
    ws: Mutex<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    next_id: AtomicU64,
    console_messages: Mutex<Vec<Value>>,
    pending_dialog: Mutex<Option<Value>>,
}

impl NativeCdpClient {
    /// Connect directly to a `ws://` CDP target URL.
    pub async fn connect(ws_url: &str) -> Result<Self, String> {
        let (ws, _resp) = connect_async(ws_url)
            .await
            .map_err(|e| format!("CDP WebSocket connect to '{ws_url}' failed: {e}"))?;
        Ok(Self {
            ws: Mutex::new(ws),
            next_id: AtomicU64::new(1),
            console_messages: Mutex::new(Vec::new()),
            pending_dialog: Mutex::new(None),
        })
    }

    /// Connect via Chromium's `/json/version` discovery endpoint.
    pub async fn connect_via_http(debug_http_base: &str) -> Result<Self, String> {
        let ws_url = discover_debugger_ws_url(debug_http_base).await?;
        Self::connect(&ws_url).await
    }

    /// Send a CDP JSON-RPC command and await the matching response ID while collecting
    /// asynchronous console & JavaScript dialog events.
    pub async fn send_command(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        let text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;

        let mut ws = self.ws.lock().await;
        ws.send(Message::Text(text.into()))
            .await
            .map_err(|e| format!("CDP send '{method}' failed: {e}"))?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("CDP command '{method}' timed out"));
            }
            let frame = tokio::time::timeout(remaining, ws.next())
                .await
                .map_err(|_| format!("CDP command '{method}' timed out"))?;

            match frame {
                Some(Ok(Message::Text(msg))) => {
                    let parsed: Value = serde_json::from_str(&msg)
                        .map_err(|e| format!("Invalid CDP JSON frame: {e}"))?;
                    if let Some(resp_id) = parsed.get("id").and_then(|v| v.as_u64())
                        && resp_id == id
                    {
                        if let Some(err) = parsed.get("error") {
                            return Err(format!("CDP error for '{method}': {err}"));
                        }
                        return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
                    }
                    // Capture asynchronous CDP events.
                    if let Some(ev_method) = parsed.get("method").and_then(|v| v.as_str()) {
                        let ev_params = parsed.get("params").cloned().unwrap_or(Value::Null);
                        if ev_method == "Runtime.consoleAPICalled" || ev_method == "Log.entryAdded"
                        {
                            self.console_messages.lock().await.push(ev_params);
                        } else if ev_method == "Page.javascriptDialogOpening" {
                            *self.pending_dialog.lock().await = Some(ev_params);
                        }
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = ws.send(Message::Pong(p)).await;
                }
                Some(Ok(Message::Close(_))) | None => {
                    return Err(format!("CDP WebSocket closed while awaiting '{method}'"));
                }
                Some(Err(e)) => {
                    return Err(format!("CDP WebSocket error: {e}"));
                }
                Some(Ok(_)) => {}
            }
        }
    }

    pub async fn drain_console_messages(&self) -> Vec<Value> {
        let mut guard = self.console_messages.lock().await;
        std::mem::take(&mut *guard)
    }

    pub async fn take_pending_dialog(&self) -> Option<Value> {
        self.pending_dialog.lock().await.take()
    }
}
