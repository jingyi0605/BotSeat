//! Lightweight RFC 1928 SOCKS5 proxy server (`127.0.0.1:18791` default) fronting
//! [`BrowserTunnelClient`](crate::browser_tunnel::ws_client::TunnelCore) (`FP-054` / `FP-092`).
//!
//! Supports:
//! - No-Authentication handshake (`0x05 0x01 0x00`)
//! - `CONNECT` (`0x01`) for IPv4 (`0x01`), Domain (`0x03`), and IPv6 (`0x04`) targets
//! - Full-duplex streaming over `botseat-browser-network.v1` mux frames in `mode == "device"/"machine"`
//! - Public-Only + `ComputerNetworkPolicy`-validated direct egress in `mode == "server"`
//! - Strict Fail-Closed rejection (zero silent direct fallback) when disconnected or invalidated

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use botseat_core::host_bridge::TOTAL_DIAL_TIMEOUT_MS;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::browser_tunnel::DirectEgressDialer;
use crate::browser_tunnel::ws_client::{RouteDecision, StreamEvent, TunnelCore};

const SOCKS5_VERSION: u8 = 0x05;
const SOCKS5_AUTH_NONE: u8 = 0x00;
const SOCKS5_AUTH_NO_ACCEPTABLE: u8 = 0xFF;

const SOCKS5_CMD_CONNECT: u8 = 0x01;

const SOCKS5_ATYP_IPV4: u8 = 0x01;
const SOCKS5_ATYP_DOMAIN: u8 = 0x03;
const SOCKS5_ATYP_IPV6: u8 = 0x04;

const SOCKS5_REP_SUCCEEDED: u8 = 0x00;
const SOCKS5_REP_GENERAL_FAILURE: u8 = 0x01;
const SOCKS5_REP_NOT_ALLOWED: u8 = 0x02;
const SOCKS5_REP_HOST_UNREACHABLE: u8 = 0x04;
const SOCKS5_REP_CONNECTION_REFUSED: u8 = 0x05;
const SOCKS5_REP_CMD_NOT_SUPPORTED: u8 = 0x07;
const SOCKS5_REP_ATYP_NOT_SUPPORTED: u8 = 0x08;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const LOCAL_READ_BUF_SIZE: usize = 32 * 1024;

/// Accept loop for the local SOCKS5 proxy server.
pub async fn run_socks5_server(
    listener: TcpListener,
    core: Arc<TunnelCore>,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _peer)) => {
                        let _ = stream.set_nodelay(true);
                        let c = Arc::clone(&core);
                        let tok = cancel.clone();
                        tokio::spawn(async move {
                            handle_socks5_client(stream, c, tok).await;
                        });
                    }
                    Err(e) => {
                        debug!(error = %e, "SOCKS5 accept error");
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
        }
    }
}

/// Accept loop for a standalone local unauthenticated SOCKS5 bridge forwarding all `CONNECT`
/// requests directly through a configured [`DirectEgressDialer`] (such as Hub Gateway upstream
/// SOCKS5 via `BOTSEAT_EGRESS_SOCKS5_URL` when no WS browser-network mux channel is configured).
pub async fn run_direct_bridge_socks5_server(
    listener: TcpListener,
    dialer: Arc<dyn DirectEgressDialer>,
    policy: botseat_core::network_policy::ComputerNetworkPolicy,
    cancel: CancellationToken,
) {
    let policy = Arc::new(policy);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _peer)) => {
                        let _ = stream.set_nodelay(true);
                        let d = Arc::clone(&dialer);
                        let p = Arc::clone(&policy);
                        let tok = cancel.clone();
                        tokio::spawn(async move {
                            handle_direct_bridge_client(stream, d, p, tok).await;
                        });
                    }
                    Err(e) => {
                        debug!(error = %e, "Standalone SOCKS5 bridge accept error");
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
        }
    }
}

async fn handle_direct_bridge_client(
    mut client: TcpStream,
    dialer: Arc<dyn DirectEgressDialer>,
    policy: Arc<botseat_core::network_policy::ComputerNetworkPolicy>,
    server_cancel: CancellationToken,
) {
    let greeting = tokio::time::timeout(HANDSHAKE_TIMEOUT, negotiate_no_auth(&mut client)).await;
    if !matches!(greeting, Ok(Ok(()))) {
        return;
    }

    let req = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_connect_request(&mut client)).await;
    let (host, port) = match req {
        Ok(Ok(target)) => target,
        Ok(Err(rep_code)) => {
            let _ = send_socks5_reply(&mut client, rep_code).await;
            return;
        }
        Err(_) => return,
    };

    let mut upstream = match dialer.connect(&host, port, &policy, &server_cancel).await {
        Ok(stream) => stream,
        Err(e) => {
            let rep = map_error_code_to_socks5_rep(e.code());
            let _ = send_socks5_reply(&mut client, rep).await;
            return;
        }
    };

    if send_socks5_reply(&mut client, SOCKS5_REP_SUCCEEDED)
        .await
        .is_err()
    {
        return;
    }

    tokio::select! {
        biased;
        _ = server_cancel.cancelled() => {}
        _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
    }
}

async fn handle_socks5_client(
    mut client: TcpStream,
    core: Arc<TunnelCore>,
    server_cancel: CancellationToken,
) {
    // 1. SOCKS5 greeting & No-Auth negotiation
    let greeting = tokio::time::timeout(HANDSHAKE_TIMEOUT, negotiate_no_auth(&mut client)).await;
    match greeting {
        Ok(Ok(())) => {}
        _ => return,
    }

    // 2. Parse SOCKS5 CONNECT request
    let req = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_connect_request(&mut client)).await;
    let (host, port) = match req {
        Ok(Ok(target)) => target,
        Ok(Err(rep_code)) => {
            let _ = send_socks5_reply(&mut client, rep_code).await;
            return;
        }
        Err(_) => return,
    };

    // 3. Enforce Fail-Closed & route decision
    let route = core.route_decision().await;
    match route {
        RouteDecision::Unavailable { reason } => {
            debug!(%host, port, %reason, "SOCKS5 CONNECT rejected fail-closed");
            core.record_rejection();
            core.sync_shared_state().await;
            let _ = send_socks5_reply(&mut client, SOCKS5_REP_HOST_UNREACHABLE).await;
        }
        RouteDecision::Machine { .. } => {
            handle_tunneled_connect(client, core, server_cancel, host, port).await;
        }
        RouteDecision::Server { .. } => {
            handle_direct_connect(client, core, server_cancel, host, port).await;
        }
    }
}

async fn handle_tunneled_connect(
    mut client: TcpStream,
    core: Arc<TunnelCore>,
    server_cancel: CancellationToken,
    host: String,
    port: u16,
) {
    let mut handle = match core.open_tunneled_stream(host, port).await {
        Ok(h) => h,
        Err(e) => {
            let rep = map_error_code_to_socks5_rep(e.code());
            let _ = send_socks5_reply(&mut client, rep).await;
            return;
        }
    };

    let mut ready_rx = handle.ready_rx.take().expect("ready_rx present");
    let ready_res = tokio::select! {
        biased;
        res = tokio::time::timeout(Duration::from_millis(TOTAL_DIAL_TIMEOUT_MS), &mut ready_rx) => {
            match res {
                Ok(Ok(inner)) => inner,
                Ok(Err(_)) => Err("stream_reset".to_owned()),
                Err(_) => Err("connect_timeout".to_owned()),
            }
        }
        _ = server_cancel.cancelled() => Err("server_shutdown".to_owned()),
        _ = handle.cancel.cancelled() => {
            match ready_rx.try_recv() {
                Ok(inner) => inner,
                Err(_) => Err("network_epoch_stale".to_owned()),
            }
        }
    };

    if let Err(code) = ready_res {
        let rep = map_error_code_to_socks5_rep(&code);
        let _ = send_socks5_reply(&mut client, rep).await;
        handle.send_reset().await;
        handle.finish().await;
        return;
    }

    if send_socks5_reply(&mut client, SOCKS5_REP_SUCCEEDED)
        .await
        .is_err()
    {
        handle.send_reset().await;
        handle.finish().await;
        return;
    }

    let mut inbound_rx = handle.inbound_rx.take().expect("inbound_rx present");
    let handle = Arc::new(handle);
    let (mut client_r, mut client_w) = client.into_split();

    // Pump local SOCKS5 client -> WS tunnel (with Window flow control)
    let h_up = Arc::clone(&handle);
    let c_up = server_cancel.clone();
    let up_task = tokio::spawn(async move {
        let mut buf = vec![0u8; LOCAL_READ_BUF_SIZE];
        loop {
            tokio::select! {
                biased;
                _ = c_up.cancelled() => {
                    h_up.send_reset().await;
                    break;
                }
                _ = h_up.cancel.cancelled() => break,
                read_res = client_r.read(&mut buf) => {
                    match read_res {
                        Ok(0) => {
                            h_up.send_fin().await;
                            break;
                        }
                        Ok(n) => {
                            if h_up.send_data(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => {
                            h_up.send_reset().await;
                            break;
                        }
                    }
                }
            }
        }
    });

    // Pump WS tunnel -> local SOCKS5 client (with Window credit replenishment)
    let h_down = Arc::clone(&handle);
    let c_down = server_cancel.clone();
    let down_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = c_down.cancelled() => break,
                _ = h_down.cancel.cancelled() => break,
                ev = inbound_rx.recv() => {
                    match ev {
                        Some(StreamEvent::Data(payload)) => {
                            let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
                            if client_w.write_all(&payload).await.is_err() {
                                h_down.send_reset().await;
                                break;
                            }
                            if h_down.send_window(len).await.is_err() {
                                break;
                            }
                        }
                        Some(StreamEvent::Fin) => {
                            let _ = client_w.shutdown().await;
                            break;
                        }
                        Some(StreamEvent::Reset(_)) | None => {
                            // Dropping `client_w` immediately closes the local TCP stream.
                            break;
                        }
                    }
                }
            }
        }
    });

    // Both tasks select on `server_cancel` and `handle.cancel`, so epoch fencing / Reset /
    // shutdown terminates both halves promptly without leaking tasks.
    let _ = tokio::join!(up_task, down_task);

    if let Ok(owned) = Arc::try_unwrap(handle) {
        owned.finish().await;
    }
}

async fn handle_direct_connect(
    mut client: TcpStream,
    core: Arc<TunnelCore>,
    server_cancel: CancellationToken,
    host: String,
    port: u16,
) {
    let (mut upstream, guard) = match core.open_direct_stream(&host, port).await {
        Ok(res) => res,
        Err(e) => {
            let rep = map_error_code_to_socks5_rep(e.code());
            let _ = send_socks5_reply(&mut client, rep).await;
            return;
        }
    };

    if send_socks5_reply(&mut client, SOCKS5_REP_SUCCEEDED)
        .await
        .is_err()
    {
        guard.finish().await;
        return;
    }

    tokio::select! {
        biased;
        _ = server_cancel.cancelled() => {}
        _ = guard.cancel.cancelled() => {}
        _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
    }

    guard.finish().await;
}

async fn negotiate_no_auth(stream: &mut TcpStream) -> Result<(), ()> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.map_err(|_| ())?;
    if hdr[0] != SOCKS5_VERSION {
        return Err(());
    }
    let nmethods = hdr[1] as usize;
    if nmethods == 0 {
        let _ = stream
            .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_NO_ACCEPTABLE])
            .await;
        return Err(());
    }
    let mut methods = vec![0u8; nmethods];
    stream.read_exact(&mut methods).await.map_err(|_| ())?;
    if !methods.contains(&SOCKS5_AUTH_NONE) {
        let _ = stream
            .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_NO_ACCEPTABLE])
            .await;
        return Err(());
    }
    stream
        .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_NONE])
        .await
        .map_err(|_| ())
}

async fn read_connect_request(stream: &mut TcpStream) -> Result<(String, u16), u8> {
    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .await
        .map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?;
    if hdr[0] != SOCKS5_VERSION || hdr[2] != 0x00 {
        return Err(SOCKS5_REP_GENERAL_FAILURE);
    }
    if hdr[1] != SOCKS5_CMD_CONNECT {
        return Err(SOCKS5_REP_CMD_NOT_SUPPORTED);
    }

    let host = match hdr[3] {
        SOCKS5_ATYP_IPV4 => {
            let mut octets = [0u8; 4];
            stream
                .read_exact(&mut octets)
                .await
                .map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?;
            Ipv4Addr::from(octets).to_string()
        }
        SOCKS5_ATYP_DOMAIN => {
            let mut len_buf = [0u8; 1];
            stream
                .read_exact(&mut len_buf)
                .await
                .map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?;
            let len = len_buf[0] as usize;
            if len == 0 {
                return Err(SOCKS5_REP_GENERAL_FAILURE);
            }
            let mut domain_buf = vec![0u8; len];
            stream
                .read_exact(&mut domain_buf)
                .await
                .map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?;
            String::from_utf8(domain_buf).map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?
        }
        SOCKS5_ATYP_IPV6 => {
            let mut octets = [0u8; 16];
            stream
                .read_exact(&mut octets)
                .await
                .map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?;
            Ipv6Addr::from(octets).to_string()
        }
        _ => return Err(SOCKS5_REP_ATYP_NOT_SUPPORTED),
    };

    let mut port_buf = [0u8; 2];
    stream
        .read_exact(&mut port_buf)
        .await
        .map_err(|_| SOCKS5_REP_GENERAL_FAILURE)?;
    let port = u16::from_be_bytes(port_buf);
    if port == 0 {
        return Err(SOCKS5_REP_NOT_ALLOWED);
    }

    Ok((host, port))
}

async fn send_socks5_reply(stream: &mut TcpStream, rep: u8) -> std::io::Result<()> {
    let reply = [
        SOCKS5_VERSION,
        rep,
        0x00,
        SOCKS5_ATYP_IPV4,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    stream.write_all(&reply).await?;
    stream.flush().await
}

fn map_error_code_to_socks5_rep(code: &str) -> u8 {
    match code {
        "destination_blocked" | "env_host_machine_unauthorized" => SOCKS5_REP_NOT_ALLOWED,
        "tunnel_fail_closed"
        | "network_epoch_stale"
        | "network_device_unavailable"
        | "dns_failed" => SOCKS5_REP_HOST_UNREACHABLE,
        "connect_failed" | "connect_timeout" => SOCKS5_REP_CONNECTION_REFUSED,
        _ => SOCKS5_REP_GENERAL_FAILURE,
    }
}
