//! DSH-WEB one-time LAN login pairing protocol (aligned with OutcomeGo `dsh-pairing.ts`).
//!
//! Flow:
//! 1. Normalize DSH-WEB host base URL (preserve path prefixes, strip trailing `/mcp`).
//! 2. Resolve the BotSeat webhook callback URL (using explicit Server settings, or deriving
//!    the OS-routed LAN interface IP via a non-sending UDP `connect` when BotSeat is bound to
//!    loopback/unspecified and DSH-WEB is on another LAN host).
//! 3. `POST /__codingns/login` with form-encoded `username` and `password` (`303` + `Set-Cookie`).
//! 4. `POST /codingns/workspaceMcp/pair-botseat` with `{ webhookUrl }` -> `{ token, webhookSecret, destinationId }`.
//! 5. Persist credentials and perform real HTTP MCP `initialize` + `tools/list` via `save_and_connect`.
//! 6. `POST /codingns/workspaceMcp/webhook-test` with `{ id: destinationId }`.
//! 7. Unconditionally `POST /__codingns/logout` to close the temporary session.

use std::future::Future;
use std::net::IpAddr;
use std::time::Duration;

use axum::http::StatusCode;
use botseat_plugins::url_guard::validate_self_hosted_endpoint;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const PAIRING_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Return the canonical plugin webhook path for `connection_id`.
pub fn work_webhook_path(connection_id: Uuid) -> String {
    format!("/api/plugin-webhooks/{connection_id}")
}

/// Validate and normalize a DSH-WEB LAN/HTTPS address, stripping trailing slashes and `/mcp`.
pub fn dsh_host_base(input: &str) -> ApiResult<String> {
    let invalid = || {
        ApiError::bad_request(
            "invalid_dsh_host",
            "Enter the LAN login address. Use HTTPS for public hosts.",
        )
    };
    let parsed = validate_self_hosted_endpoint(input.trim(), true).map_err(|_| invalid())?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(invalid());
    }
    let trimmed = parsed.as_str().trim_end_matches('/');
    let base = trimmed.strip_suffix("/mcp").unwrap_or(trimmed);
    Ok(base.trim_end_matches('/').to_owned())
}

fn is_loopback_or_unspecified_host(hostname: &str) -> bool {
    let clean = hostname.trim_matches(|c| c == '[' || c == ']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

fn is_unspecified_host(hostname: &str) -> bool {
    let clean = hostname.trim_matches(|c| c == '[' || c == ']');
    clean.parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified())
}

fn is_local_or_private_url(base: &str) -> bool {
    let Ok(url) = Url::parse(base) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let clean = host.trim_matches(|c| c == '[' || c == ']');
    if clean.eq_ignore_ascii_case("localhost") || clean.ends_with(".local") {
        return true;
    }
    match clean.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

/// Derive the local IP interface the OS would use to reach `remote_host` without sending packets.
async fn detect_local_ip_for_remote(remote_host: &str) -> Option<IpAddr> {
    let clean = remote_host.trim_matches(|c| c == '[' || c == ']');
    let bind_addr = match clean.parse::<IpAddr>() {
        Ok(IpAddr::V6(_)) => "[::]:0",
        _ => "0.0.0.0:0",
    };
    let socket = tokio::net::UdpSocket::bind(bind_addr).await.ok()?;
    socket.connect((clean, 9)).await.ok()?;
    socket.local_addr().ok().map(|addr| addr.ip())
}

/// Compute the full webhook URL that DSH-WEB should deliver callbacks to during pairing.
pub async fn pairing_webhook_url_from_parts(
    connection_id: Uuid,
    configured_base: Option<&str>,
    fallback_base: &str,
    dsh_base: &str,
) -> ApiResult<String> {
    let missing = || {
        ApiError::bad_request(
            "missing_webhook_base",
            "Set the webhook receiving server URL first.",
        )
    };
    let raw_base = configured_base
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_base.trim());
    if raw_base.is_empty() {
        return Err(missing());
    }
    let mut url = Url::parse(raw_base).map_err(|_| missing())?;
    let host_name = url.host_str().ok_or_else(missing)?.to_owned();
    let remote_url = Url::parse(dsh_base).map_err(|_| {
        ApiError::bad_request(
            "invalid_dsh_host",
            "Enter the LAN login address. Use HTTPS for public hosts.",
        )
    })?;
    let remote_host = remote_url.host_str().unwrap_or("").to_owned();
    let has_explicit = configured_base.is_some_and(|s| !s.trim().is_empty());

    if !has_explicit && is_loopback_or_unspecified_host(&host_name) {
        if !is_loopback_or_unspecified_host(&remote_host) {
            let local_ip = detect_local_ip_for_remote(&remote_host)
                .await
                .ok_or_else(missing)?;
            let host_str = match local_ip {
                IpAddr::V4(v4) => v4.to_string(),
                IpAddr::V6(v6) => format!("[{v6}]"),
            };
            url.set_host(Some(&host_str)).map_err(|_| missing())?;
        } else if is_unspecified_host(&host_name) {
            // `0.0.0.0` / `::` is a bind address, not a routable callback target on localhost.
            let loopback = if host_name.contains(':') {
                "[::1]"
            } else {
                "127.0.0.1"
            };
            url.set_host(Some(loopback)).map_err(|_| missing())?;
        }
    }

    let base_str = url.as_str().trim_end_matches('/');
    Ok(format!("{base_str}{}", work_webhook_path(connection_id)))
}

fn format_host_port_base(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("http://[{trimmed}]:{port}")
    } else {
        format!("http://{trimmed}:{port}")
    }
}

/// Resolve the pairing webhook URL using BotSeat's Server settings + `BOTSEAT_PUBLIC_URL`/bind fallback.
/// Only persisted Server settings suppress loopback LAN IP auto-detection (matching OutcomeGo).
pub async fn pairing_webhook_url(
    state: &AppState,
    connection_id: Uuid,
    dsh_base: &str,
) -> ApiResult<String> {
    let configured =
        crate::settings::webhooks::resolve_saved_plugin_webhook_base_url(state).await?;
    let fallback = std::env::var("BOTSEAT_PUBLIC_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            state
                .config
                .public_url
                .as_deref()
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| format_host_port_base(&state.config.host, state.config.port));
    pairing_webhook_url_from_parts(connection_id, configured.as_deref(), &fallback, dsh_base).await
}

fn extract_session_cookie(headers: &reqwest::header::HeaderMap) -> Option<String> {
    for val in headers.get_all(reqwest::header::SET_COOKIE) {
        if let Ok(raw) = val.to_str()
            && let Some(first) = raw.split(';').next().map(str::trim)
            && !first.is_empty()
            && first.contains('=')
        {
            return Some(first.to_owned());
        }
    }
    None
}

fn build_pairing_client(dsh_base: &str) -> ApiResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PAIRING_HTTP_TIMEOUT);
    if is_local_or_private_url(dsh_base) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| {
        ApiError::custom(
            StatusCode::INTERNAL_SERVER_ERROR,
            "http_client_error",
            format!("Failed to build HTTP client for DSH pairing: {e}"),
            false,
        )
    })
}

async fn send_rpc(
    client: &reqwest::Client,
    base: &str,
    cookie: &str,
    action: &str,
    payload: Value,
) -> ApiResult<Value> {
    let method = format!("workspaceMcp/{action}");
    let rpc_id = Uuid::new_v4().to_string();
    let url = format!("{base}/codingns/{method}");
    let reply = client
        .post(&url)
        .header(reqwest::header::COOKIE, cookie)
        .json(&json!({
            "type": "client-request",
            "method": method,
            "rpcId": rpc_id,
            "payload": payload,
        }))
        .send()
        .await
        .map_err(|_| {
            ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "dsh_unreachable",
                "Could not reach the DSH Host. Check its LAN address.",
                true,
            )
        })?;

    let status = reply.status();
    let envelope: Value = reply.json().await.unwrap_or(Value::Null);
    let ok = status.is_success()
        && envelope.get("rpcId").and_then(Value::as_str) == Some(rpc_id.as_str())
        && envelope
            .get("result")
            .and_then(|r| r.get("ok"))
            .and_then(Value::as_bool)
            == Some(true);

    if !ok {
        let rpc_code = envelope
            .get("result")
            .and_then(|r| r.get("error"))
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str);
        if status == StatusCode::NOT_FOUND || rpc_code == Some("CODINGNS_RPC_NOT_FOUND") {
            return Err(ApiError::conflict(
                "dsh_pairing_unsupported",
                "Update the DSH Host to a version with BotSeat pairing, or use manual setup.",
            ));
        }
        return Err(ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "dsh_pairing_failed",
            "Host setup failed. Check owner access and Workspace MCP settings.",
            false,
        ));
    }

    Ok(envelope
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

/// Execute the complete one-time DSH-WEB LAN pairing handshake and close the login session.
pub async fn pair_dsh_host<F, Fut>(
    host_url: &str,
    username: &str,
    password: &str,
    webhook_url: &str,
    save_and_connect: F,
) -> ApiResult<()>
where
    F: FnOnce(String, String, String) -> Fut,
    Fut: Future<Output = ApiResult<()>>,
{
    let base = dsh_host_base(host_url)?;
    let client = build_pairing_client(&base)?;

    let login_url = format!("{base}/__codingns/login");
    let login_resp = client
        .post(&login_url)
        .form(&[("username", username), ("password", password)])
        .send()
        .await
        .map_err(|_| {
            ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "dsh_unreachable",
                "Could not reach the DSH Host. Check its LAN address.",
                true,
            )
        })?;

    let login_status = login_resp.status();
    let cookie = extract_session_cookie(login_resp.headers());
    drop(login_resp);

    if login_status == StatusCode::TOO_MANY_REQUESTS {
        return Err(ApiError::custom(
            StatusCode::TOO_MANY_REQUESTS,
            "dsh_login_limited",
            "DSH login is rate limited. Try again later.",
            true,
        ));
    }
    let Some(cookie) = cookie.filter(|_| login_status == StatusCode::SEE_OTHER) else {
        return Err(ApiError::bad_request(
            "dsh_login_failed",
            "Check the LAN username, password, and Host login protection.",
        ));
    };

    let outcome: ApiResult<()> = async {
        // Prefer canonical `workspaceMcp/pair-botseat`; automatically fall back to legacy
        // `workspaceMcp/pair-outcomego` for DSH Hosts prior to the BotSeat rename.
        let pair = match send_rpc(
            &client,
            &base,
            &cookie,
            "pair-botseat",
            json!({ "webhookUrl": webhook_url }),
        )
        .await
        {
            Ok(v) => v,
            Err(ApiError::Core(ref c)) if c.code() == "dsh_pairing_unsupported" => {
                send_rpc(
                    &client,
                    &base,
                    &cookie,
                    "pair-outcomego",
                    json!({ "webhookUrl": webhook_url }),
                )
                .await?
            }
            Err(ApiError::Custom { ref code, .. }) if code == "dsh_pairing_unsupported" => {
                send_rpc(
                    &client,
                    &base,
                    &cookie,
                    "pair-outcomego",
                    json!({ "webhookUrl": webhook_url }),
                )
                .await?
            }
            Err(err) => return Err(err),
        };

        let token = pair
            .get("token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let webhook_secret = pair
            .get("webhookSecret")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let destination_id = pair
            .get("destinationId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let (Some(token), Some(webhook_secret), Some(destination_id)) =
            (token, webhook_secret, destination_id)
        else {
            return Err(ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "invalid_dsh_pairing",
                "The DSH Host returned incomplete pairing settings.",
                false,
            ));
        };

        save_and_connect(format!("{base}/mcp"), token, webhook_secret).await?;

        let test = send_rpc(
            &client,
            &base,
            &cookie,
            "webhook-test",
            json!({ "id": destination_id }),
        )
        .await?;
        if test.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(ApiError::custom(
                StatusCode::BAD_GATEWAY,
                "dsh_webhook_test_failed",
                "MCP connected. Check the webhook receiving server URL and run setup again.",
                false,
            ));
        }

        Ok(())
    }
    .await;

    // Unconditionally close the temporary DSH login session.
    let logout_url = format!("{base}/__codingns/logout");
    let _ = client
        .post(&logout_url)
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await;

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Bytes;
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use std::sync::{Arc, Mutex};

    #[test]
    fn dsh_host_base_preserves_prefix_and_enforces_scheme() {
        assert_eq!(
            dsh_host_base("https://host.example/lan/mcp").unwrap(),
            "https://host.example/lan"
        );
        assert_eq!(
            dsh_host_base("http://127.0.0.1:13080/mcp/").unwrap(),
            "http://127.0.0.1:13080"
        );
        assert!(dsh_host_base("http://public.example").is_err());
        assert!(dsh_host_base("http://127.0.0.1:13080/?q=1").is_err());
    }

    #[tokio::test]
    async fn pairing_webhook_url_uses_configured_base_or_replaces_unspecified() {
        let id = Uuid::nil();
        let configured = pairing_webhook_url_from_parts(
            id,
            Some("https://outcome.example/proxy/"),
            "http://127.0.0.1:8985",
            "https://host.example/lan",
        )
        .await
        .unwrap();
        assert_eq!(
            configured,
            format!("https://outcome.example/proxy/api/plugin-webhooks/{id}")
        );

        let local = pairing_webhook_url_from_parts(
            id,
            None,
            "http://0.0.0.0:8985",
            "http://127.0.0.1:13080",
        )
        .await
        .unwrap();
        assert_eq!(
            local,
            format!("http://127.0.0.1:8985/api/plugin-webhooks/{id}")
        );

        assert_eq!(format_host_port_base("::", 8985), "http://[::]:8985");
        let local_v6 = pairing_webhook_url_from_parts(
            id,
            None,
            &format_host_port_base("::", 8985),
            "http://[::1]:13080",
        )
        .await
        .unwrap();
        assert_eq!(
            local_v6,
            format!("http://[::1]:8985/api/plugin-webhooks/{id}")
        );
    }

    #[tokio::test]
    async fn pair_dsh_host_logs_in_saves_before_test_and_always_logs_out() {
        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let order_login = order.clone();
        let order_pair = order.clone();
        let order_test = order.clone();
        let order_logout = order.clone();

        let app = Router::new()
            .route(
                "/lan/__codingns/login",
                post(move |body: Bytes| {
                    let order = order_login.clone();
                    async move {
                        order.lock().unwrap().push("login".to_owned());
                        let text = String::from_utf8_lossy(&body);
                        assert!(text.contains("username=owner"));
                        assert!(text.contains("password=secret-pass"));
                        (
                            StatusCode::SEE_OTHER,
                            [(reqwest::header::SET_COOKIE, "session=fixture; HttpOnly")],
                        )
                    }
                }),
            )
            .route(
                "/lan/codingns/workspaceMcp/pair-botseat",
                post(move |headers: HeaderMap, body: Bytes| {
                    let order = order_pair.clone();
                    async move {
                        order.lock().unwrap().push("pair-botseat".to_owned());
                        assert_eq!(headers.get("cookie").unwrap(), "session=fixture");
                        let v: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(
                            v["payload"]["webhookUrl"],
                            "http://127.0.0.1:8985/api/plugin-webhooks/test"
                        );
                        axum::Json(json!({
                            "rpcId": v["rpcId"],
                            "result": {
                                "ok": true,
                                "value": {
                                    "token": "dsh-tok-1",
                                    "webhookSecret": "whsec-1",
                                    "destinationId": "dest-1"
                                }
                            }
                        }))
                    }
                }),
            )
            .route(
                "/lan/codingns/workspaceMcp/webhook-test",
                post(move |headers: HeaderMap, body: Bytes| {
                    let order = order_test.clone();
                    async move {
                        order.lock().unwrap().push("webhook-test".to_owned());
                        assert_eq!(headers.get("cookie").unwrap(), "session=fixture");
                        let v: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(v["payload"]["id"], "dest-1");
                        axum::Json(json!({
                            "rpcId": v["rpcId"],
                            "result": {
                                "ok": true,
                                "value": { "ok": false }
                            }
                        }))
                    }
                }),
            )
            .route(
                "/lan/__codingns/logout",
                post(move |headers: HeaderMap| {
                    let order = order_logout.clone();
                    async move {
                        order.lock().unwrap().push("logout".to_owned());
                        assert_eq!(headers.get("cookie").unwrap(), "session=fixture");
                        StatusCode::SEE_OTHER.into_response()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let order_save = order.clone();
        let err = pair_dsh_host(
            &format!("http://{addr}/lan/mcp"),
            "owner",
            "secret-pass",
            "http://127.0.0.1:8985/api/plugin-webhooks/test",
            move |mcp_url, token, secret| {
                let order = order_save.clone();
                async move {
                    order.lock().unwrap().push("save".to_owned());
                    assert_eq!(mcp_url, format!("http://{addr}/lan/mcp"));
                    assert_eq!(token, "dsh-tok-1");
                    assert_eq!(secret, "whsec-1");
                    Ok(())
                }
            },
        )
        .await
        .unwrap_err();

        server.abort();
        assert!(format!("{err:?}").contains("dsh_webhook_test_failed"));
        assert_eq!(
            *order.lock().unwrap(),
            vec!["login", "pair-botseat", "save", "webhook-test", "logout"]
        );
    }

    #[tokio::test]
    async fn pair_dsh_host_falls_back_to_pair_outcomego_when_pair_botseat_missing() {
        let app = Router::new()
            .route(
                "/__codingns/login",
                post(|| async {
                    (
                        StatusCode::SEE_OTHER,
                        [(reqwest::header::SET_COOKIE, "session=fb; HttpOnly")],
                    )
                }),
            )
            .route(
                "/codingns/workspaceMcp/pair-botseat",
                post(|body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    axum::Json(json!({
                        "rpcId": v["rpcId"],
                        "result": { "ok": false, "error": { "code": "CODINGNS_RPC_NOT_FOUND" } }
                    }))
                }),
            )
            .route(
                "/codingns/workspaceMcp/pair-outcomego",
                post(|body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    axum::Json(json!({
                        "rpcId": v["rpcId"],
                        "result": {
                            "ok": true,
                            "value": {
                                "token": "dsh-tok-fb",
                                "webhookSecret": "whsec-fb",
                                "destinationId": "dest-fb"
                            }
                        }
                    }))
                }),
            )
            .route(
                "/codingns/workspaceMcp/webhook-test",
                post(|body: Bytes| async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    axum::Json(json!({
                        "rpcId": v["rpcId"],
                        "result": { "ok": true, "value": { "ok": true } }
                    }))
                }),
            )
            .route(
                "/__codingns/logout",
                post(|| async { StatusCode::SEE_OTHER.into_response() }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        pair_dsh_host(
            &format!("http://{addr}"),
            "owner",
            "pass",
            "http://127.0.0.1:8985/api/plugin-webhooks/test",
            |_, tok, sec| async move {
                assert_eq!(tok, "dsh-tok-fb");
                assert_eq!(sec, "whsec-fb");
                Ok(())
            },
        )
        .await
        .unwrap();

        server.abort();
    }

    #[tokio::test]
    async fn invalid_login_never_saves() {
        let app = Router::new().route(
            "/__codingns/login",
            post(|| async { StatusCode::UNAUTHORIZED }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let saved = Arc::new(Mutex::new(false));
        let saved_clone = saved.clone();
        let err = pair_dsh_host(
            &format!("http://{addr}"),
            "owner",
            "wrong",
            "http://127.0.0.1:8985/api/plugin-webhooks/test",
            move |_, _, _| {
                let saved = saved_clone.clone();
                async move {
                    *saved.lock().unwrap() = true;
                    Ok(())
                }
            },
        )
        .await
        .unwrap_err();

        server.abort();
        assert!(format!("{err:?}").contains("dsh_login_failed"));
        assert!(!*saved.lock().unwrap());
    }
}
