use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use subtle::ConstantTimeEq;
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, oneshot};
use url::Url;

use crate::error::{DesktopError, DesktopResult};
use crate::window::{MAIN_WINDOW_LABEL, ensure_main_window};

pub const PLUGIN_OAUTH_RESULT_EVENT: &str = "plugin-oauth:result";
pub const MAX_CONCURRENT_OAUTH_FLOWS: usize = 8;
pub const DEFAULT_OAUTH_TIMEOUT_SECS: u64 = 300;
const MAX_HTTP_REQUEST_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginOAuthStartResult {
    pub flow_id: String,
    pub connection_id: String,
    pub scope: String,
    pub redirect_uri: String,
    pub state: String,
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginOAuthCallbackPayload {
    pub flow_id: String,
    pub connection_id: String,
    pub scope: String,
    /// `"completed"` | `"denied"` | `"timeout"` | `"cancelled"` | `"error"`
    pub status: String,
    pub ok: bool,
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

pub struct DesktopPluginOAuth {
    semaphore: Arc<Semaphore>,
    active_cancellers: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
    connection_to_flow: Arc<Mutex<HashMap<String, String>>>,
}

impl Default for DesktopPluginOAuth {
    fn default() -> Self {
        Self::new(MAX_CONCURRENT_OAUTH_FLOWS)
    }
}

impl DesktopPluginOAuth {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            active_cancellers: Arc::new(Mutex::new(HashMap::new())),
            connection_to_flow: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Starts a loopback OAuth callback listener aligned with
    /// Spec 012 `plugin_oauth_start(scope, connection_id, force)`.
    /// Zero tokens are ever exchanged or stored locally; only the authorization code/status is
    /// delivered back to `main` so the currently selected BotSeat Server exchanges it.
    pub async fn start_flow<F>(
        &self,
        scope: String,
        connection_id: String,
        force: bool,
        expected_state: Option<String>,
        timeout: Duration,
        on_complete: F,
    ) -> DesktopResult<PluginOAuthStartResult>
    where
        F: FnOnce(PluginOAuthCallbackPayload) + Send + 'static,
    {
        if scope.trim().is_empty() || connection_id.trim().is_empty() {
            return Err(DesktopError::invalid_input(
                "OAuth scope and connectionId are required",
            ));
        }

        // If `force` is true, cancel any prior flow for the same `(scope, connection_id)`
        let conn_key = format!("{}|{}", scope.trim(), connection_id.trim());
        if force {
            if let Some(old_flow) = self
                .connection_to_flow
                .lock()
                .ok()
                .and_then(|m| m.get(&conn_key).cloned())
            {
                self.cancel_flow(&old_flow);
            }
        }

        let permit = self.semaphore.clone().try_acquire_owned().map_err(|_| {
            DesktopError::new(
                "oauth_concurrency_limit",
                format!("Maximum concurrent OAuth flows ({MAX_CONCURRENT_OAUTH_FLOWS}) reached"),
            )
        })?;

        let state_token = match expected_state {
            Some(s) if s.trim().len() >= 16 => s.trim().to_string(),
            Some(_) => {
                return Err(DesktopError::invalid_input(
                    "OAuth state token must be at least 16 characters",
                ));
            }
            None => format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            ),
        };

        // Provider redirects must match the URIs registered by the server.
        // Other plugin flows continue to use an ephemeral loopback port.
        let (port, callback_path) = match scope.as_str() {
            "inference:openai-codex" => (1455, "/auth/callback"),
            "inference:claude-code" => (53692, "/callback"),
            "inference:google-ai-ultra" => (8085, "/oauth2callback"),
            _ => (0, "/callback"),
        };
        let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| {
            DesktopError::new(
                "oauth_port_unavailable",
                format!("Failed to bind loopback OAuth port: {e}"),
            )
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| DesktopError::internal(format!("Failed to read OAuth port: {e}")))?
            .port();

        let flow_id = uuid::Uuid::new_v4().to_string();
        let redirect_uri = format!("http://127.0.0.1:{port}{callback_path}");
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

        if let Ok(mut map) = self.active_cancellers.lock() {
            map.insert(flow_id.clone(), cancel_tx);
        }
        if let Ok(mut cmap) = self.connection_to_flow.lock() {
            cmap.insert(conn_key.clone(), flow_id.clone());
        }

        let cancellers_ref = self.active_cancellers.clone();
        let conn_map_ref = self.connection_to_flow.clone();
        let flow_id_clone = flow_id.clone();
        let scope_clone = scope.clone();
        let connection_id_clone = connection_id.clone();
        let expected_state_clone = state_token.clone();

        tokio::spawn(async move {
            let _permit = permit;
            let deadline = tokio::time::sleep(timeout);
            tokio::pin!(deadline);

            let final_payload = loop {
                tokio::select! {
                    _ = &mut deadline => {
                        break PluginOAuthCallbackPayload {
                            flow_id: flow_id_clone.clone(),
                            connection_id: connection_id_clone.clone(),
                            scope: scope_clone.clone(),
                            status: "timeout".to_string(),
                            ok: false,
                            code: None,
                            state: None,
                            error: Some("oauth_timeout".to_string()),
                            error_description: Some("OAuth authorization timed out".to_string()),
                        };
                    }
                    _ = &mut cancel_rx => {
                        break PluginOAuthCallbackPayload {
                            flow_id: flow_id_clone.clone(),
                            connection_id: connection_id_clone.clone(),
                            scope: scope_clone.clone(),
                            status: "cancelled".to_string(),
                            ok: false,
                            code: None,
                            state: None,
                            error: Some("cancelled".to_string()),
                            error_description: Some("OAuth authorization was cancelled".to_string()),
                        };
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _peer)) = accepted else {
                            continue;
                        };
                        if let Some(payload) = handle_oauth_connection(
                            stream,
                            &flow_id_clone,
                            &connection_id_clone,
                            &scope_clone,
                            &expected_state_clone,
                            callback_path,
                        ).await {
                            break payload;
                        }
                    }
                }
            };

            if let Ok(mut map) = cancellers_ref.lock() {
                map.remove(&flow_id_clone);
            }
            if let Ok(mut cmap) = conn_map_ref.lock() {
                if cmap.get(&conn_key).map(String::as_str) == Some(flow_id_clone.as_str()) {
                    cmap.remove(&conn_key);
                }
            }
            on_complete(final_payload);
        });

        Ok(PluginOAuthStartResult {
            flow_id,
            connection_id,
            scope,
            redirect_uri,
            state: state_token,
            expires_in_secs: timeout.as_secs(),
        })
    }

    pub fn cancel_flow(&self, flow_id: &str) -> bool {
        if let Ok(mut map) = self.active_cancellers.lock() {
            if let Some(tx) = map.remove(flow_id) {
                let _ = tx.send(());
                return true;
            }
        }
        false
    }
}

pub fn constant_time_state_eq(expected: &str, actual: &str) -> bool {
    if expected.len() != actual.len() {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(actual.as_bytes()))
}

async fn handle_oauth_connection(
    mut stream: TcpStream,
    flow_id: &str,
    connection_id: &str,
    scope: &str,
    expected_state: &str,
    callback_path: &str,
) -> Option<PluginOAuthCallbackPayload> {
    let mut buf = vec![0u8; MAX_HTTP_REQUEST_BYTES];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .ok()?
        .ok()?;
    if n == 0 {
        return None;
    }

    let req_text = String::from_utf8_lossy(&buf[..n]);
    let first_line = req_text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if method != "GET" {
        write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "<html><body><h1>Method Not Allowed</h1></body></html>",
        )
        .await;
        return None;
    }

    let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Malformed callback request</h1></body></html>",
        )
        .await;
        return None;
    };

    if parsed.path() != callback_path {
        write_http_response(
            &mut stream,
            "404 Not Found",
            "<html><body><h1>Not Found</h1></body></html>",
        )
        .await;
        return None;
    }

    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    let incoming_state = params.get("state").map(String::as_str).unwrap_or("");
    if incoming_state.is_empty() || !constant_time_state_eq(expected_state, incoming_state) {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Invalid or missing OAuth state</h1><p>You may close this tab.</p></body></html>",
        )
        .await;
        return None;
    }

    if let Some(err) = params.get("error").filter(|s| !s.trim().is_empty()) {
        let desc = params.get("error_description").cloned();
        write_http_response(
            &mut stream,
            "200 OK",
            "<html><body><h1>Authorization declined</h1><p>You may return to BotSeat and close this tab.</p></body></html>",
        )
        .await;
        return Some(PluginOAuthCallbackPayload {
            flow_id: flow_id.to_string(),
            connection_id: connection_id.to_string(),
            scope: scope.to_string(),
            status: "denied".to_string(),
            ok: false,
            code: None,
            state: Some(incoming_state.to_string()),
            error: Some(err.clone()),
            error_description: desc,
        });
    }

    let Some(code) = params.get("code").filter(|s| !s.trim().is_empty()) else {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Missing authorization code</h1></body></html>",
        )
        .await;
        return None;
    };

    write_http_response(
        &mut stream,
        "200 OK",
        "<html><body><h1>Authorization complete</h1><p>Returning to BotSeat. You may safely close this tab.</p></body></html>",
    )
    .await;

    Some(PluginOAuthCallbackPayload {
        flow_id: flow_id.to_string(),
        connection_id: connection_id.to_string(),
        scope: scope.to_string(),
        status: "completed".to_string(),
        ok: true,
        code: Some(code.clone()),
        state: Some(incoming_state.to_string()),
        error: None,
        error_description: None,
    })
}

async fn write_http_response(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store, no-cache, must-revalidate\r\n\
         Pragma: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

pub fn validate_external_http_url(url: &str) -> DesktopResult<Url> {
    let target = Url::parse(url).map_err(|_| DesktopError::invalid_input("Invalid URL"))?;
    if !matches!(target.scheme(), "http" | "https") || !target.has_host() {
        return Err(DesktopError::invalid_input(
            "Expected an http:// or https:// URL",
        ));
    }
    Ok(target)
}

#[tauri::command]
pub fn open_provider_url(window: WebviewWindow, url: String) -> DesktopResult<()> {
    ensure_main_window(&window, "open_provider_url")?;
    let target = Url::parse(&url).map_err(|_| DesktopError::invalid_input("Invalid URL"))?;
    if target.scheme() != "https" || !target.has_host() {
        return Err(DesktopError::invalid_input(
            "Expected an HTTPS provider link",
        ));
    }
    crate::open_asset::invoke_os_opener(std::path::Path::new(target.as_str()), "open")
}

#[tauri::command]
pub fn open_external_url(window: WebviewWindow, url: String) -> DesktopResult<()> {
    ensure_main_window(&window, "open_external_url")?;
    let target = validate_external_http_url(&url)?;
    crate::open_asset::invoke_os_opener(std::path::Path::new(target.as_str()), "open")
}

#[tauri::command]
pub async fn plugin_oauth_start(
    window: WebviewWindow,
    app: AppHandle,
    oauth: State<'_, DesktopPluginOAuth>,
    scope: String,
    connection_id: String,
    force: Option<bool>,
    expected_state: Option<String>,
) -> DesktopResult<PluginOAuthStartResult> {
    ensure_main_window(&window, "plugin_oauth_start")?;
    let app_clone = app.clone();
    oauth
        .start_flow(
            scope,
            connection_id,
            force.unwrap_or(false),
            expected_state,
            Duration::from_secs(DEFAULT_OAUTH_TIMEOUT_SECS),
            move |payload| {
                let _ = app_clone.emit_to(MAIN_WINDOW_LABEL, PLUGIN_OAUTH_RESULT_EVENT, payload);
            },
        )
        .await
}

#[tauri::command]
pub async fn plugin_oauth_cancel(
    window: WebviewWindow,
    oauth: State<'_, DesktopPluginOAuth>,
    flow_id: String,
) -> DesktopResult<bool> {
    ensure_main_window(&window, "plugin_oauth_cancel")?;
    Ok(oauth.cancel_flow(&flow_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send_raw_http(addr: &str, request: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn inference_listener_accepts_only_the_registered_callback_path() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let task = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                if let Some(payload) = handle_oauth_connection(
                    stream,
                    "fixture",
                    "session",
                    "inference:openai-codex",
                    "test-state",
                    "/auth/callback",
                )
                .await
                {
                    return payload;
                }
            }
            panic!("No callback received");
        });
        for (path, status) in [("/callback", "404"), ("/auth/callback", "200")] {
            let response = send_raw_http(
                &addr,
                &format!(
                    "GET {path}?code=abc&state=test-state HTTP/1.1\r\nHost: localhost\r\n\r\n"
                ),
            )
            .await;
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
        }
        assert_eq!(task.await.unwrap().code.as_deref(), Some("abc"));
    }

    #[tokio::test]
    async fn accepts_valid_callback_rejects_bad_state_and_emits_connection_status() {
        let mgr = DesktopPluginOAuth::new(8);
        let (tx, rx) = oneshot::channel();
        let started = mgr
            .start_flow(
                "personal|http://127.0.0.1:8787".into(),
                "conn-feishu-1".into(),
                false,
                Some("state-token-1234567890".into()),
                Duration::from_secs(10),
                move |p| {
                    let _ = tx.send(p);
                },
            )
            .await
            .unwrap();

        let parsed = Url::parse(&started.redirect_uri).unwrap();
        let addr = format!("127.0.0.1:{}", parsed.port().unwrap());

        let resp_bad = send_raw_http(
            &addr,
            "GET /callback?code=abc&state=wrong-state-token-000 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert!(resp_bad.starts_with("HTTP/1.1 400 Bad Request"));
        assert!(resp_bad.contains("Cache-Control: no-store"));
        assert!(resp_bad.contains("frame-ancestors 'none'"));

        let resp_ok = send_raw_http(
            &addr,
            "GET /callback?code=auth-code-777&state=state-token-1234567890 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert!(resp_ok.starts_with("HTTP/1.1 200 OK"));
        let payload = rx.await.unwrap();
        assert!(payload.ok);
        assert_eq!(payload.connection_id, "conn-feishu-1");
        assert_eq!(payload.status, "completed");
        assert_eq!(payload.code.as_deref(), Some("auth-code-777"));
    }

    #[tokio::test]
    async fn enforces_max_concurrency_and_timeout() {
        let mgr = DesktopPluginOAuth::new(2);
        let f1 = mgr
            .start_flow(
                "s".into(),
                "c1".into(),
                false,
                None,
                Duration::from_secs(30),
                |_| {},
            )
            .await
            .unwrap();
        let f2 = mgr
            .start_flow(
                "s".into(),
                "c2".into(),
                false,
                None,
                Duration::from_secs(30),
                |_| {},
            )
            .await
            .unwrap();
        let err = mgr
            .start_flow(
                "s".into(),
                "c3".into(),
                false,
                None,
                Duration::from_secs(30),
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "oauth_concurrency_limit");
        assert!(mgr.cancel_flow(&f1.flow_id));
        assert!(mgr.cancel_flow(&f2.flow_id));
    }

    #[test]
    fn validate_external_http_url_allows_http_and_https_only() {
        assert!(validate_external_http_url("https://example.com/docs").is_ok());
        assert!(validate_external_http_url("http://10.255.0.45:28790/test").is_ok());
        assert!(validate_external_http_url("javascript:alert(1)").is_err());
        assert!(validate_external_http_url("file:///etc/passwd").is_err());
        assert!(validate_external_http_url("data:text/html,hi").is_err());
        assert!(validate_external_http_url("http://").is_err());
    }
}
