//! Optional direct HTTP/1.1 manual host bridge listener (aligned with OutcomeGo `bridge.ts`).
//!
//! Only binds when explicitly configured (e.g. `BOTSEAT_HOST_BRIDGE_PORT` + token) so normal
//! desktop sessions remain 100% outbound-only with zero listening ports.

use std::net::SocketAddr;
use std::sync::Arc;

use botseat_host_bridge::HostBridgeWorker;
use botseat_host_bridge::worker::core_error_to_http_status;
use bytes::Bytes;
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_LOCAL_BRIDGE_BODY_BYTES: usize = 4 * 1024 * 1024;

pub struct LocalBridgeConfig {
    pub bind_addr: SocketAddr,
    pub bearer_token: String,
    pub machine_id: Uuid,
    pub label: String,
}

/// Spawn a lightweight direct HTTP/1.1 bridge server that shares `HostBridgeWorker`'s exact
/// path whitelist, capability registry, shell job manager, and screen controller.
pub async fn spawn_local_bridge_server(
    cfg: LocalBridgeConfig,
    worker: Arc<HostBridgeWorker>,
    cancel: CancellationToken,
) -> std::io::Result<SocketAddr> {
    if !cfg.bind_addr.ip().is_loopback() && cfg.bearer_token.trim().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Non-loopback BOTSEAT_HOST_BRIDGE_HOST requires a non-empty BOTSEAT_HOST_BRIDGE_TOKEN",
        ));
    }
    let listener = TcpListener::bind(cfg.bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let cfg = Arc::new(cfg);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                accept_res = listener.accept() => {
                    let Ok((stream, _peer)) = accept_res else { break };
                    let w = Arc::clone(&worker);
                    let c = Arc::clone(&cfg);
                    let req_cancel = cancel.child_token();
                    tokio::spawn(async move {
                        let _ = handle_connection(stream, w, c, req_cancel).await;
                    });
                }
            }
        }
    });

    Ok(local_addr)
}

async fn handle_connection(
    mut stream: TcpStream,
    worker: Arc<HostBridgeWorker>,
    cfg: Arc<LocalBridgeConfig>,
    cancel: CancellationToken,
) -> std::io::Result<()> {
    let Some((method, path, auth_header, body)) = read_http_request(&mut stream).await? else {
        return Ok(());
    };

    let clean_path = path.split('?').next().unwrap_or(&path);

    if method == "GET" && clean_path == "/health" {
        let payload = serde_json::to_vec(&json!({
            "ok": true,
            "status": "ready",
            "machineId": cfg.machine_id,
        }))
        .unwrap_or_default();
        return write_http_response(&mut stream, 200, &payload).await;
    }

    if !is_authorized(auth_header.as_deref(), &cfg.bearer_token) {
        let payload = serde_json::to_vec(&json!({ "error": "unauthorized" })).unwrap_or_default();
        return write_http_response(&mut stream, 401, &payload).await;
    }

    if method == "POST" && clean_path == "/v1/machines" {
        let payload = serde_json::to_vec(&json!({
            "machines": [{
                "machineId": cfg.machine_id,
                "label": cfg.label,
            }]
        }))
        .unwrap_or_default();
        return write_http_response(&mut stream, 200, &payload).await;
    }

    match worker
        .dispatch_http_request(&method, &path, body, cancel)
        .await
    {
        Ok((status, resp_body)) => write_http_response(&mut stream, status, &resp_body).await,
        Err(err) => {
            let status = core_error_to_http_status(&err);
            let payload = serde_json::to_vec(&json!({
                "error": {
                    "code": err.code(),
                    "message": err.message(),
                }
            }))
            .unwrap_or_default();
            write_http_response(&mut stream, status, &payload).await
        }
    }
}

fn is_authorized(header_val: Option<&str>, expected_token: &str) -> bool {
    if expected_token.is_empty() {
        return true;
    }
    let Some(raw) = header_val else {
        return false;
    };
    let supplied = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .unwrap_or("")
        .trim();
    let a = supplied.as_bytes();
    let b = expected_token.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> std::io::Result<Option<(String, String, Option<String>, Bytes)>> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return Ok(None);
        }
    }

    let head_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head_str.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let path = parts.next().unwrap_or("/").to_owned();

    let mut content_length: usize = 0;
    let mut auth_header = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("authorization") {
                auth_header = Some(v.trim().to_owned());
            }
        }
    }

    if content_length > MAX_LOCAL_BRIDGE_BODY_BYTES {
        let _ = write_http_response(stream, 413, b"{\"error\":\"body_too_large\"}").await;
        return Ok(None);
    }

    let mut body = Vec::with_capacity(content_length);
    body.extend_from_slice(&buf[header_end..]);
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(tmp.len());
        let n = stream.read(&mut tmp[..to_read]).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);

    Ok(Some((method, path, auth_header, Bytes::from(body))))
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_host_bridge::{
        HostBridgeDispatcher, IdentityResolveOptions, MachineEnrollmentClient,
        SystemHardwareIdProvider, resolve_or_persist_machine_identity,
    };

    #[tokio::test]
    async fn local_bridge_server_enforces_bearer_and_runs_real_host_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let opts = IdentityResolveOptions {
            app_data_path: Some(tmp.path().to_path_buf()),
            user_data_path: tmp.path().to_path_buf(),
            explicit_user_data_dir_flag: false,
        };
        let first = resolve_or_persist_machine_identity(&opts, &SystemHardwareIdProvider)
            .expect("resolve real hardware machine identity");
        let second = resolve_or_persist_machine_identity(&opts, &SystemHardwareIdProvider)
            .expect("re-resolve persisted machine identity");
        assert_eq!(first.machine_id, second.machine_id);
        assert!(
            first.hardware_fingerprint.is_some(),
            "macOS host must derive a non-empty hardware fingerprint"
        );
        eprintln!(
            "[macOS-live] stable machine_id={} has_hw_fp={}",
            first.machine_id,
            first.hardware_fingerprint.is_some()
        );

        let enrollment = MachineEnrollmentClient::new("http://127.0.0.1:9").unwrap();
        let worker = Arc::new(HostBridgeWorker::new(
            enrollment,
            first.machine_id,
            "MacBook Live Test".to_owned(),
            Arc::new(HostBridgeDispatcher::new()),
        ));
        let cancel = CancellationToken::new();
        let token = "local-bridge-secret-token";
        let addr = spawn_local_bridge_server(
            LocalBridgeConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                bearer_token: token.to_owned(),
                machine_id: first.machine_id,
                label: "MacBook Live Test".to_owned(),
            },
            worker,
            cancel.clone(),
        )
        .await
        .unwrap();

        let http = reqwest::Client::new();
        let base = format!("http://{addr}");

        // /health works without bearer auth
        let health = http.get(format!("{base}/health")).send().await.unwrap();
        assert_eq!(health.status(), 200);

        // Wrong bearer token is rejected with 401
        let unauth = http
            .post(format!("{base}/v1/machines"))
            .bearer_auth("wrong-token")
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // Valid bearer token returns machine descriptor
        let machines: serde_json::Value = http
            .post(format!("{base}/v1/machines"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            machines["machines"][0]["machineId"].as_str(),
            Some(first.machine_id.to_string().as_str())
        );

        // Real host shell command through local manual bridge -> HostBridgeWorker -> /v1/await-shell
        #[cfg(target_os = "windows")]
        let test_cmd = "echo live-local-bridge-ok";
        #[cfg(not(target_os = "windows"))]
        let test_cmd = "printf 'live-local-bridge-ok'";

        let shell_resp: serde_json::Value = http
            .post(format!("{base}/v1/shell"))
            .bearer_auth(token)
            .json(&json!({
                "botId": "bot-live-test",
                "scopeType": "bot",
                "scopeId": "bot-live-test",
                "command": test_cmd,
                "timeoutMs": 5000
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let job_id = shell_resp["jobId"]
            .as_str()
            .expect("spawned job must return jobId")
            .to_owned();
        let await_resp: serde_json::Value = http
            .post(format!("{base}/v1/await-shell"))
            .bearer_auth(token)
            .json(&json!({
                "jobId": job_id,
                "waitMs": 5000
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(await_resp["status"], "completed");
        assert_eq!(
            await_resp["stdout"].as_str().map(str::trim),
            Some("live-local-bridge-ok")
        );
        eprintln!(
            "[host-live] local manual bridge /v1/shell + /v1/await-shell ok at {base}: stdout={:?}",
            await_resp["stdout"].as_str().map(str::trim)
        );

        cancel.cancel();
    }
}
