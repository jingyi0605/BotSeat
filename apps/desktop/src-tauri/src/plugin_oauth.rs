use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use subtle::ConstantTimeEq;
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, oneshot};
use url::Url;

use crate::error::{DesktopError, DesktopResult};
use crate::window::{MAIN_WINDOW_LABEL, ensure_main_window};

pub const PLUGIN_OAUTH_RESULT_EVENT: &str = "plugin-oauth:result";
pub const DESKTOP_DEEP_LINK_OAUTH_REDIRECT: &str = "botseat://app/v1/oauth/callback";
pub const MAX_CONCURRENT_OAUTH_FLOWS: usize = 8;
pub const DEFAULT_OAUTH_TIMEOUT_SECS: u64 = 300;
const MAX_HTTP_REQUEST_BYTES: usize = 16 * 1024;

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
    pub redirect_uri: String,
    /// `"completed"` | `"denied"` | `"timeout"` | `"cancelled"` | `"error"`
    pub status: String,
    pub ok: bool,
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
    pub iss: Option<String>,
}

/// Callback parameters delivered via `botseat://app/v1/oauth/callback` deep link.
#[derive(Debug, Clone)]
pub struct DeepLinkOAuthDelivery {
    pub flow_id: Option<String>,
    pub state: String,
    pub code: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
    pub iss: Option<String>,
}

struct ActiveFlowControl {
    expected_state: String,
    cancel_tx: Option<oneshot::Sender<()>>,
    deep_link_tx: Option<oneshot::Sender<DeepLinkOAuthDelivery>>,
    done_notify: Arc<Notify>,
}

pub struct DesktopPluginOAuth {
    semaphore: Arc<Semaphore>,
    active_flows: Arc<Mutex<HashMap<String, ActiveFlowControl>>>,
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
            active_flows: Arc::new(Mutex::new(HashMap::new())),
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
        self.start_flow_with_options(
            scope,
            connection_id,
            force,
            expected_state,
            None,
            false,
            timeout,
            on_complete,
        )
        .await
    }

    /// Starts either a loopback (`http://127.0.0.1:<port>/callback`) or deep-link
    /// (`botseat://app/v1/oauth/callback`) desktop OAuth flow.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_flow_with_options<F>(
        &self,
        scope: String,
        connection_id: String,
        force: bool,
        expected_state: Option<String>,
        loopback_port: Option<u16>,
        use_deep_link: bool,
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

        if let Some(port) = loopback_port {
            if port != 0 && port < 1024 {
                return Err(DesktopError::invalid_input(
                    "OAuth loopback port must be 0 (automatic) or between 1024 and 65535",
                ));
            }
        }

        // If `force` is true, cancel any prior flow for the same `(scope, connection_id)`
        // and await its listener/permit drop so fixed-port rebinds never race with EADDRINUSE.
        let conn_key = format!("{}|{}", scope.trim(), connection_id.trim());
        if force {
            if let Some(old_flow) = self
                .connection_to_flow
                .lock()
                .ok()
                .and_then(|m| m.get(&conn_key).cloned())
            {
                self.cancel_flow_and_wait(&old_flow).await;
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

        let is_inference_scope = matches!(
            scope.as_str(),
            "inference:openai-codex" | "inference:claude-code" | "inference:google-ai-ultra"
        );

        let (listener, callback_path, redirect_uri) = if use_deep_link && !is_inference_scope {
            (
                None,
                "/v1/oauth/callback",
                DESKTOP_DEEP_LINK_OAUTH_REDIRECT.to_string(),
            )
        } else {
            // Provider redirects must match the URIs registered by the server.
            // Other plugin flows use the configured loopback port or an ephemeral port.
            let (port, path) = match scope.as_str() {
                "inference:openai-codex" => (1455, "/auth/callback"),
                "inference:claude-code" => (53692, "/callback"),
                "inference:google-ai-ultra" => (8085, "/oauth2callback"),
                _ => (loopback_port.unwrap_or(0), "/callback"),
            };
            let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| {
                DesktopError::new(
                    "oauth_port_unavailable",
                    format!("Failed to bind loopback OAuth port: {e}"),
                )
            })?;
            let bound_port = listener
                .local_addr()
                .map_err(|e| DesktopError::internal(format!("Failed to read OAuth port: {e}")))?
                .port();
            (
                Some(listener),
                path,
                format!("http://127.0.0.1:{bound_port}{path}"),
            )
        };

        let flow_id = uuid::Uuid::new_v4().to_string();
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        let (deep_link_tx, mut deep_link_rx) = if listener.is_none() {
            let (tx, rx) = oneshot::channel::<DeepLinkOAuthDelivery>();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let done_notify = Arc::new(Notify::new());

        if let Ok(mut map) = self.active_flows.lock() {
            map.insert(
                flow_id.clone(),
                ActiveFlowControl {
                    expected_state: state_token.clone(),
                    cancel_tx: Some(cancel_tx),
                    deep_link_tx,
                    done_notify: done_notify.clone(),
                },
            );
        }
        if let Ok(mut cmap) = self.connection_to_flow.lock() {
            cmap.insert(conn_key.clone(), flow_id.clone());
        }

        let flows_ref = self.active_flows.clone();
        let conn_map_ref = self.connection_to_flow.clone();
        let flow_id_clone = flow_id.clone();
        let scope_clone = scope.clone();
        let connection_id_clone = connection_id.clone();
        let redirect_uri_clone = redirect_uri.clone();
        let expected_state_clone = state_token.clone();

        tokio::spawn(async move {
            let deadline = tokio::time::sleep(timeout);
            tokio::pin!(deadline);

            let final_payload = loop {
                tokio::select! {
                    _ = &mut deadline => {
                        break PluginOAuthCallbackPayload {
                            flow_id: flow_id_clone.clone(),
                            connection_id: connection_id_clone.clone(),
                            scope: scope_clone.clone(),
                            redirect_uri: redirect_uri_clone.clone(),
                            status: "timeout".to_string(),
                            ok: false,
                            code: None,
                            state: None,
                            error: Some("oauth_timeout".to_string()),
                            error_description: Some("OAuth authorization timed out".to_string()),
                            iss: None,
                        };
                    }
                    _ = &mut cancel_rx => {
                        break PluginOAuthCallbackPayload {
                            flow_id: flow_id_clone.clone(),
                            connection_id: connection_id_clone.clone(),
                            scope: scope_clone.clone(),
                            redirect_uri: redirect_uri_clone.clone(),
                            status: "cancelled".to_string(),
                            ok: false,
                            code: None,
                            state: None,
                            error: Some("cancelled".to_string()),
                            error_description: Some("OAuth authorization was cancelled".to_string()),
                            iss: None,
                        };
                    }
                    delivered = async {
                        match deep_link_rx.as_mut() {
                            Some(rx) => rx.await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if let Ok(dl) = delivered {
                            if let Some(err) = dl.error.filter(|s| !s.trim().is_empty()) {
                                break PluginOAuthCallbackPayload {
                                    flow_id: flow_id_clone.clone(),
                                    connection_id: connection_id_clone.clone(),
                                    scope: scope_clone.clone(),
                                    redirect_uri: redirect_uri_clone.clone(),
                                    status: "denied".to_string(),
                                    ok: false,
                                    code: None,
                                    state: Some(dl.state),
                                    error: Some(err),
                                    error_description: dl.error_description,
                                    iss: dl.iss,
                                };
                            }
                            if let Some(code) = dl.code.filter(|s| !s.trim().is_empty()) {
                                break PluginOAuthCallbackPayload {
                                    flow_id: flow_id_clone.clone(),
                                    connection_id: connection_id_clone.clone(),
                                    scope: scope_clone.clone(),
                                    redirect_uri: redirect_uri_clone.clone(),
                                    status: "completed".to_string(),
                                    ok: true,
                                    code: Some(code),
                                    state: Some(dl.state),
                                    error: None,
                                    error_description: None,
                                    iss: dl.iss,
                                };
                            }
                        }
                        break PluginOAuthCallbackPayload {
                            flow_id: flow_id_clone.clone(),
                            connection_id: connection_id_clone.clone(),
                            scope: scope_clone.clone(),
                            redirect_uri: redirect_uri_clone.clone(),
                            status: "error".to_string(),
                            ok: false,
                            code: None,
                            state: None,
                            error: Some("oauth_callback_invalid".to_string()),
                            error_description: Some("Deep-link OAuth callback was missing code or error".to_string()),
                            iss: None,
                        };
                    }
                    accepted = async {
                        match listener.as_ref() {
                            Some(l) => l.accept().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let Ok((stream, _peer)) = accepted else {
                            continue;
                        };
                        if let Some(payload) = handle_oauth_connection(
                            stream,
                            &flow_id_clone,
                            &connection_id_clone,
                            &scope_clone,
                            &redirect_uri_clone,
                            &expected_state_clone,
                            callback_path,
                        ).await {
                            break payload;
                        }
                    }
                }
            };

            // Explicitly release socket & concurrency permit BEFORE notifying waiters so an
            // immediate `force = true` restart can safely re-bind the same fixed loopback port.
            drop(listener);
            drop(permit);
            if let Ok(mut map) = flows_ref.lock() {
                map.remove(&flow_id_clone);
            }
            if let Ok(mut cmap) = conn_map_ref.lock() {
                if cmap.get(&conn_key).map(String::as_str) == Some(flow_id_clone.as_str()) {
                    cmap.remove(&conn_key);
                }
            }
            done_notify.notify_one();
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

    /// Delivers a `botseat://app/v1/oauth/callback` deep link to the matching active flow
    /// using constant-time `state` verification. Returns `true` if a live flow consumed it.
    pub fn complete_from_deep_link(&self, delivery: DeepLinkOAuthDelivery) -> bool {
        if delivery.state.trim().is_empty() {
            return false;
        }
        let has_code = delivery
            .code
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
        let has_error = delivery
            .error
            .as_deref()
            .is_some_and(|e| !e.trim().is_empty());
        if has_code == has_error {
            return false;
        }

        let tx = {
            let Ok(mut map) = self.active_flows.lock() else {
                return false;
            };
            let matched_id = map.iter().find_map(|(fid, ctrl)| {
                let flow_matches = delivery
                    .flow_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|wanted| wanted == fid);
                if flow_matches && constant_time_state_eq(&ctrl.expected_state, &delivery.state) {
                    Some(fid.clone())
                } else {
                    None
                }
            });
            matched_id.and_then(|fid| map.get_mut(&fid).and_then(|ctrl| ctrl.deep_link_tx.take()))
        };

        match tx {
            Some(sender) => sender.send(delivery).is_ok(),
            None => false,
        }
    }

    pub fn cancel_flow(&self, flow_id: &str) -> bool {
        if let Ok(mut map) = self.active_flows.lock() {
            if let Some(mut ctrl) = map.remove(flow_id) {
                if let Some(tx) = ctrl.cancel_tx.take() {
                    let _ = tx.send(());
                    return true;
                }
            }
        }
        false
    }

    /// Cancels `flow_id` and awaits release of its TCP listener & semaphore permit so an
    /// immediate restart on a fixed loopback port cannot hit `EADDRINUSE` or permit starvation.
    pub async fn cancel_flow_and_wait(&self, flow_id: &str) -> bool {
        let notify = {
            let Ok(mut map) = self.active_flows.lock() else {
                return false;
            };
            let Some(mut ctrl) = map.remove(flow_id) else {
                return false;
            };
            let notify = ctrl.done_notify.clone();
            if let Some(tx) = ctrl.cancel_tx.take() {
                let _ = tx.send(());
            }
            notify
        };
        let _ = tokio::time::timeout(Duration::from_secs(1), notify.notified()).await;
        true
    }
}

pub fn constant_time_state_eq(expected: &str, actual: &str) -> bool {
    if expected.len() != actual.len() {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(actual.as_bytes()))
}

fn parse_single_host_header(req_text: &str) -> Option<&str> {
    let mut found: Option<&str> = None;
    for line in req_text.lines().skip(1) {
        let trimmed_line = line.trim_end_matches('\r');
        if trimmed_line.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed_line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                if found.is_some() {
                    return None;
                }
                let host = val.trim();
                if host.is_empty() {
                    return None;
                }
                found = Some(host);
            }
        }
    }
    found
}

fn host_matches_redirect(host_header: &str, redirect_uri: &str, scope: &str) -> bool {
    let Ok(expected) = Url::parse(redirect_uri) else {
        return false;
    };
    let Some(expected_host) = expected.host_str() else {
        return false;
    };
    let expected_authority = match expected.port() {
        Some(port) => format!("{expected_host}:{port}"),
        None => expected_host.to_string(),
    };
    if host_header.eq_ignore_ascii_case(&expected_authority) {
        return true;
    }
    // Inference providers (`openai-codex`, `claude-code`) register `http://localhost:<port>/...`
    // while listening on `127.0.0.1:<port>`.
    if matches!(scope, "inference:openai-codex" | "inference:claude-code") {
        if let Some(port) = expected.port() {
            if host_header.eq_ignore_ascii_case(&format!("localhost:{port}")) {
                return true;
            }
        }
    }
    false
}

async fn handle_oauth_connection(
    mut stream: TcpStream,
    flow_id: &str,
    connection_id: &str,
    scope: &str,
    redirect_uri: &str,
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

    let Some(host_header) = parse_single_host_header(&req_text) else {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Invalid callback host</h1></body></html>",
        )
        .await;
        return None;
    };
    if !host_matches_redirect(host_header, redirect_uri, scope) {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Invalid callback host</h1></body></html>",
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

    // Reject duplicate query parameters (aligned with OutcomeGo `plugin-oauth.ts`).
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut params: HashMap<String, String> = HashMap::new();
    for (k, v) in parsed.query_pairs() {
        let key = k.into_owned();
        *counts.entry(key.clone()).or_insert(0) += 1;
        params.insert(key, v.into_owned());
    }
    if ["state", "code", "error", "iss"]
        .iter()
        .any(|k| counts.get(*k).copied().unwrap_or(0) > 1)
    {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Duplicate OAuth callback parameters</h1></body></html>",
        )
        .await;
        return None;
    }

    let incoming_state = params.get("state").map(String::as_str).unwrap_or("");
    if incoming_state.is_empty()
        || incoming_state.len() > 4096
        || !constant_time_state_eq(expected_state, incoming_state)
    {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Invalid or missing OAuth state</h1><p>You may close this tab.</p></body></html>",
        )
        .await;
        return None;
    }

    let code_opt = params.get("code").filter(|s| !s.trim().is_empty()).cloned();
    let err_opt = params
        .get("error")
        .filter(|s| !s.trim().is_empty())
        .cloned();
    let iss_opt = params.get("iss").filter(|s| !s.trim().is_empty()).cloned();
    if code_opt.is_some() == err_opt.is_some()
        || code_opt.as_ref().is_some_and(|c| c.len() > 8192)
        || err_opt.as_ref().is_some_and(|e| e.len() > 1000)
        || iss_opt.as_ref().is_some_and(|i| i.len() > 2000)
    {
        write_http_response(
            &mut stream,
            "400 Bad Request",
            "<html><body><h1>Invalid OAuth callback parameters</h1></body></html>",
        )
        .await;
        return None;
    }

    if let Some(err) = err_opt {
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
            redirect_uri: redirect_uri.to_string(),
            status: "denied".to_string(),
            ok: false,
            code: None,
            state: Some(incoming_state.to_string()),
            error: Some(err),
            error_description: desc,
            iss: iss_opt,
        });
    }

    let code = code_opt?;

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
        redirect_uri: redirect_uri.to_string(),
        status: "completed".to_string(),
        ok: true,
        code: Some(code),
        state: Some(incoming_state.to_string()),
        error: None,
        error_description: None,
        iss: iss_opt,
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
#[allow(clippy::too_many_arguments)]
pub async fn plugin_oauth_start(
    window: WebviewWindow,
    app: AppHandle,
    oauth: State<'_, DesktopPluginOAuth>,
    scope: String,
    connection_id: String,
    force: Option<bool>,
    expected_state: Option<String>,
    loopback_port: Option<u16>,
    use_deep_link: Option<bool>,
) -> DesktopResult<PluginOAuthStartResult> {
    ensure_main_window(&window, "plugin_oauth_start")?;
    let app_clone = app.clone();
    oauth
        .start_flow_with_options(
            scope,
            connection_id,
            force.unwrap_or(false),
            expected_state,
            loopback_port,
            use_deep_link.unwrap_or(false),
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
    Ok(oauth.cancel_flow_and_wait(&flow_id).await)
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
                    "http://127.0.0.1:1455/auth/callback",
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
                    "GET {path}?code=abc&state=test-state HTTP/1.1\r\nHost: localhost:1455\r\n\r\n"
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

        // Mismatched or portless Host header must be rejected with 400 (DNS rebinding protection).
        let resp_bad_host = send_raw_http(
            &addr,
            "GET /callback?code=auth-code-777&state=state-token-1234567890 HTTP/1.1\r\nHost: evil.example\r\n\r\n",
        )
        .await;
        assert!(resp_bad_host.starts_with("HTTP/1.1 400 Bad Request"));

        let resp_portless_host = send_raw_http(
            &addr,
            "GET /callback?code=auth-code-777&state=state-token-1234567890 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert!(resp_portless_host.starts_with("HTTP/1.1 400 Bad Request"));

        let resp_bad = send_raw_http(
            &addr,
            &format!(
                "GET /callback?code=abc&state=wrong-state-token-000 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp_bad.starts_with("HTTP/1.1 400 Bad Request"));
        assert!(resp_bad.contains("Cache-Control: no-store"));
        assert!(resp_bad.contains("frame-ancestors 'none'"));

        let resp_ok = send_raw_http(
            &addr,
            &format!(
                "GET /callback?code=auth-code-777&state=state-token-1234567890 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
            ),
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

    #[tokio::test]
    async fn deep_link_flow_completes_on_matching_state_and_rejects_mismatch() {
        let mgr = DesktopPluginOAuth::new(8);
        let (tx, rx) = oneshot::channel();
        let started = mgr
            .start_flow_with_options(
                "personal|http://127.0.0.1:8787".into(),
                "conn-notion-dl".into(),
                false,
                Some("dl-state-token-0123456789".into()),
                None,
                true,
                Duration::from_secs(10),
                move |p| {
                    let _ = tx.send(p);
                },
            )
            .await
            .unwrap();
        assert_eq!(started.redirect_uri, DESKTOP_DEEP_LINK_OAUTH_REDIRECT);

        // Wrong state must be rejected without consuming the active flow.
        assert!(!mgr.complete_from_deep_link(DeepLinkOAuthDelivery {
            flow_id: Some(started.flow_id.clone()),
            state: "wrong-state-token-00000000".into(),
            code: Some("bad".into()),
            error: None,
            error_description: None,
            iss: None,
        }));

        // Matching state resolves the flow.
        assert!(mgr.complete_from_deep_link(DeepLinkOAuthDelivery {
            flow_id: None,
            state: "dl-state-token-0123456789".into(),
            code: Some("deep-link-code-999".into()),
            error: None,
            error_description: None,
            iss: Some("https://provider.example".into()),
        }));
        let payload = rx.await.unwrap();
        assert!(payload.ok);
        assert_eq!(payload.status, "completed");
        assert_eq!(payload.redirect_uri, DESKTOP_DEEP_LINK_OAUTH_REDIRECT);
        assert_eq!(payload.code.as_deref(), Some("deep-link-code-999"));
        assert_eq!(payload.iss.as_deref(), Some("https://provider.example"));
    }

    #[tokio::test]
    async fn rejects_privileged_loopback_port_and_duplicate_query_params() {
        let mgr = DesktopPluginOAuth::new(8);
        let err = mgr
            .start_flow_with_options(
                "personal".into(),
                "c1".into(),
                false,
                None,
                Some(80),
                false,
                Duration::from_secs(5),
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, "INVALID_INPUT");

        let (tx, rx) = oneshot::channel();
        let started = mgr
            .start_flow(
                "personal".into(),
                "c2".into(),
                false,
                Some("dup-check-state-12345678".into()),
                Duration::from_secs(10),
                move |p| {
                    let _ = tx.send(p);
                },
            )
            .await
            .unwrap();
        let parsed = Url::parse(&started.redirect_uri).unwrap();
        let addr = format!("127.0.0.1:{}", parsed.port().unwrap());

        // Duplicate `code` must be rejected with 400.
        let resp_dup = send_raw_http(
            &addr,
            &format!(
                "GET /callback?code=a&code=b&state=dup-check-state-12345678 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp_dup.starts_with("HTTP/1.1 400 Bad Request"));

        // Both `code` and `error` must be rejected with 400.
        let resp_both = send_raw_http(
            &addr,
            &format!(
                "GET /callback?code=a&error=access_denied&state=dup-check-state-12345678 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp_both.starts_with("HTTP/1.1 400 Bad Request"));

        // Clean provider denial succeeds with 200 and reports status="denied".
        let resp_deny = send_raw_http(
            &addr,
            &format!(
                "GET /callback?error=access_denied&state=dup-check-state-12345678 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp_deny.starts_with("HTTP/1.1 200 OK"));
        let payload = rx.await.unwrap();
        assert!(!payload.ok);
        assert_eq!(payload.status, "denied");
        assert_eq!(payload.error.as_deref(), Some("access_denied"));
    }

    #[tokio::test]
    async fn force_restart_cleanly_rebinds_same_fixed_loopback_port() {
        // Reserve an ephemeral port, release it, then start two forced flows on that exact port
        // with concurrency=1 to prove both the TcpListener and Semaphore permit drop before rebind.
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fixed_port = probe.local_addr().unwrap().port();
        drop(probe);

        let mgr = DesktopPluginOAuth::new(1);
        let f1 = mgr
            .start_flow_with_options(
                "personal".into(),
                "conn-fixed".into(),
                false,
                None,
                Some(fixed_port),
                false,
                Duration::from_secs(30),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(
            f1.redirect_uri,
            format!("http://127.0.0.1:{fixed_port}/callback")
        );

        let f2 = mgr
            .start_flow_with_options(
                "personal".into(),
                "conn-fixed".into(),
                true,
                None,
                Some(fixed_port),
                false,
                Duration::from_secs(30),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(f2.redirect_uri, f1.redirect_uri);
        assert_ne!(f2.flow_id, f1.flow_id);
        assert!(mgr.cancel_flow_and_wait(&f2.flow_id).await);
    }
}
