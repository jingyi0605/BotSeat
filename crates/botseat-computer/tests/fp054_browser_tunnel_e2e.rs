//! Real end-to-end tests for `botseat-computer` `BrowserTunnelClient` + local SOCKS5 (`:18791`)
//! data plane, 12-byte `botseat-browser-network.v1` mux window flow control, epoch fencing,
//! Fail-Closed tunnel drop protection, exponential backoff reconnect, Public-Only direct egress,
//! and Spec 007 network governance alignment (`FP-054`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::to_bytes;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use botseat_computer::browser::cdp_client::chromium_launch_args_with_proxy;
use botseat_computer::browser_tunnel::{
    BrowserTunnelConfig, DirectEgressDialer, FAIL_CLOSED_BLACKHOLE_PROXY, RouteDecision,
    spawn_browser_tunnel, spawn_browser_tunnel_with_dialer, start_configured_browser_tunnel,
};
use botseat_computer::network::nft_rules::POLICY_ROUTE_TABLE_ID;
use botseat_computer::network::{
    BOTSEAT_FWMARK, BrowserNetworkState, DEFAULT_SOCKS5_PORT, render_nftables_ruleset,
    render_policy_routing_plan,
};
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::CoreError;
use botseat_core::host_bridge::{ControlMessage, MuxFrame, MuxFrameType, NETWORK_PROTOCOL};
use botseat_core::network_policy::ComputerNetworkPolicy;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WsQuery {
    computer_id: Option<Uuid>,
}

struct MockTunnelServerState {
    expected_token: String,
    expected_computer_id: Uuid,
    accept_ws: AtomicBool,
    echo_addr: SocketAddr,
    http_addr: SocketAddr,
    initial_route: Mutex<ControlMessage>,
    applied_epochs: AsyncMutex<Vec<String>>,
    window_frames_from_client: AtomicUsize,
    window_frames_to_client: AtomicUsize,
    open_frames_seen: AtomicUsize,
    active_ws_tx: AsyncMutex<Option<mpsc::Sender<ServerCmd>>>,
}

enum ServerCmd {
    SendFrame(MuxFrame),
    CloseWs,
}

async fn mock_ws_handler(
    State(st): State<Arc<MockTunnelServerState>>,
    headers: HeaderMap,
    Query(q): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if !st.accept_ws.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    assert!(
        !headers.contains_key(header::ORIGIN),
        "Internal WS client must NEVER send an Origin header"
    );
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(auth, format!("Bearer {}", st.expected_token));
    assert_eq!(q.computer_id, Some(st.expected_computer_id));
    assert_eq!(
        headers
            .get("x-botseat-computer-id")
            .and_then(|v| v.to_str().ok()),
        Some(st.expected_computer_id.to_string().as_str())
    );

    ws.protocols([NETWORK_PROTOCOL])
        .on_upgrade(move |socket| run_mock_tunnel_ws(st, socket))
        .into_response()
}

async fn run_mock_tunnel_ws(st: Arc<MockTunnelServerState>, socket: WebSocket) {
    let (mut sink, mut reader) = socket.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<ServerCmd>(256);
    *st.active_ws_tx.lock().await = Some(cmd_tx.clone());

    let initial_route = st.initial_route.lock().unwrap().clone();
    if let Ok(rf) = MuxFrame::control_json(&initial_route) {
        let _ = cmd_tx.send(ServerCmd::SendFrame(rf)).await;
    }

    let streams: Arc<AsyncMutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>> =
        Arc::new(AsyncMutex::new(HashMap::new()));

    loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    ServerCmd::SendFrame(frame) => {
                        if frame.frame_type == MuxFrameType::Window {
                            st.window_frames_to_client.fetch_add(1, Ordering::Relaxed);
                        }
                        if let Ok(raw) = frame.encode()
                            && sink.send(WsMessage::Binary(raw.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    ServerCmd::CloseWs => {
                        let _ = sink.send(WsMessage::Close(None)).await;
                        break;
                    }
                }
            }
            next = reader.next() => {
                let Some(Ok(msg)) = next else { break };
                match msg {
                    WsMessage::Binary(raw) => {
                        let frame = MuxFrame::decode(&raw).expect("valid mux frame");
                        match frame.frame_type {
                            MuxFrameType::Control => {
                                if let Ok(ControlMessage::Applied { epoch, .. }) = frame.parse_control() {
                                    st.applied_epochs.lock().await.push(epoch);
                                }
                            }
                            MuxFrameType::Open => {
                                st.open_frames_seen.fetch_add(1, Ordering::Relaxed);
                                let sid = frame.stream_id;
                                let target = frame.parse_open().expect("valid open target");
                                let upstream_addr = if target.port == 80 {
                                    st.http_addr
                                } else {
                                    st.echo_addr
                                };
                                let tx_c = cmd_tx.clone();
                                let streams_c = Arc::clone(&streams);
                                let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(128);
                                streams.lock().await.insert(sid, in_tx);
                                tokio::spawn(async move {
                                    let Ok(tcp) = TcpStream::connect(upstream_addr).await else {
                                        if let Ok(ef) = MuxFrame::stream_error(sid, "connect_failed") {
                                            let _ = tx_c.send(ServerCmd::SendFrame(ef)).await;
                                        }
                                        return;
                                    };
                                    let _ = tx_c.send(ServerCmd::SendFrame(MuxFrame::ready(sid).unwrap())).await;
                                    let (mut r, mut w) = tcp.into_split();
                                    let tx_w = tx_c.clone();
                                    let write_task = tokio::spawn(async move {
                                        while let Some(chunk) = in_rx.recv().await {
                                            if chunk.is_empty() {
                                                let _ = w.shutdown().await;
                                                break;
                                            }
                                            let len = chunk.len() as u32;
                                            if w.write_all(&chunk).await.is_err() {
                                                break;
                                            }
                                            if let Ok(wf) = MuxFrame::window(sid, len) {
                                                let _ = tx_w.send(ServerCmd::SendFrame(wf)).await;
                                            }
                                        }
                                    });
                                    let mut buf = vec![0u8; 16 * 1024];
                                    loop {
                                        match r.read(&mut buf).await {
                                            Ok(0) => {
                                                let _ = tx_c.send(ServerCmd::SendFrame(MuxFrame::fin(sid).unwrap())).await;
                                                break;
                                            }
                                            Ok(n) => {
                                                let _ = tx_c.send(ServerCmd::SendFrame(MuxFrame::data(sid, buf[..n].to_vec()).unwrap())).await;
                                            }
                                            Err(_) => {
                                                let _ = tx_c.send(ServerCmd::SendFrame(MuxFrame::reset(sid).unwrap())).await;
                                                break;
                                            }
                                        }
                                    }
                                    write_task.abort();
                                    streams_c.lock().await.remove(&sid);
                                });
                            }
                            MuxFrameType::Data => {
                                if let Some(tx) = streams.lock().await.get(&frame.stream_id).cloned() {
                                    let _ = tx.send(frame.payload).await;
                                }
                            }
                            MuxFrameType::Window => {
                                st.window_frames_from_client.fetch_add(1, Ordering::Relaxed);
                            }
                            MuxFrameType::Fin => {
                                if let Some(tx) = streams.lock().await.get(&frame.stream_id).cloned() {
                                    let _ = tx.send(Vec::new()).await;
                                }
                            }
                            MuxFrameType::Reset => {
                                streams.lock().await.remove(&frame.stream_id);
                            }
                            _ => {}
                        }
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    streams.lock().await.clear();
}

async fn spawn_echo_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if sock.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

async fn spawn_http_target_server() -> SocketAddr {
    let app = Router::new()
        .route("/ping", get(|| async { "pong-from-http-target" }))
        .route("/echo", post(|body: axum::body::Bytes| async move { body }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

/// Perform a raw RFC 1928 SOCKS5 No-Auth + CONNECT handshake and return `(reply_code, stream)`.
async fn socks5_raw_connect(
    proxy_addr: SocketAddr,
    atyp: u8,
    addr_bytes: &[u8],
    port: u16,
) -> (u8, TcpStream) {
    let mut sock = TcpStream::connect(proxy_addr).await.unwrap();
    sock.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut method_resp = [0u8; 2];
    sock.read_exact(&mut method_resp).await.unwrap();
    assert_eq!(method_resp, [0x05, 0x00]);

    let mut req = vec![0x05, 0x01, 0x00, atyp];
    req.extend_from_slice(addr_bytes);
    req.extend_from_slice(&port.to_be_bytes());
    sock.write_all(&req).await.unwrap();

    let mut rep_hdr = [0u8; 4];
    sock.read_exact(&mut rep_hdr).await.unwrap();
    assert_eq!(rep_hdr[0], 0x05);
    let bind_len = match rep_hdr[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut l = [0u8; 1];
            sock.read_exact(&mut l).await.unwrap();
            l[0] as usize + 2
        }
        other => panic!("Unexpected SOCKS5 bind atyp {other}"),
    };
    let mut discard = vec![0u8; bind_len];
    sock.read_exact(&mut discard).await.unwrap();
    (rep_hdr[1], sock)
}

struct CountingDirectDialer {
    hits: Arc<AtomicUsize>,
    redirect: SocketAddr,
}

#[async_trait]
impl DirectEgressDialer for CountingDirectDialer {
    async fn connect(
        &self,
        _host: &str,
        _port: u16,
        _policy: &ComputerNetworkPolicy,
        _cancel: &CancellationToken,
    ) -> Result<TcpStream, CoreError> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        TcpStream::connect(self.redirect)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))
    }
}

#[tokio::test]
async fn fp054_socks5_ws_mux_bidirectional_large_payload_window_flow_control_and_health() {
    // 1. Verify Spec 007 governance alignment: port/table/fwmark/Chromium proxy args
    assert_eq!(DEFAULT_SOCKS5_PORT, 18791);
    assert_eq!(POLICY_ROUTE_TABLE_ID, DEFAULT_SOCKS5_PORT as u32);
    assert_eq!(BOTSEAT_FWMARK, 0x4f54);

    let tmp = tempfile::tempdir().unwrap();
    let args = chromium_launch_args_with_proxy(9300, tmp.path(), Some("socks5://127.0.0.1:18791"));
    assert!(
        args.iter()
            .any(|a| a == "--proxy-server=socks5://127.0.0.1:18791")
    );
    assert!(args.iter().any(|a| a.starts_with("--host-resolver-rules=")));

    let pol = ComputerNetworkPolicy::default();
    let nft = render_nftables_ruleset(&pol, &[], None, 8787, None);
    assert!(nft.ruleset.contains("oifname \"lo\" accept"));
    assert!(nft.ruleset.contains("meta mark 0x4f54 accept"));
    assert!(nft.ruleset.contains("redirect to :5353"));
    let route_plan = render_policy_routing_plan(&pol, &[], None, 8787, &[], true);
    assert!(
        route_plan
            .table_routes
            .iter()
            .any(|r| r.contains("table 18791"))
    );

    // 2. Boot mock 12-byte WS tunnel server + local HTTP & TCP echo targets
    let echo_addr = spawn_echo_server().await;
    let http_addr = spawn_http_target_server().await;
    let comp_id = Uuid::now_v7();
    let token = "test-internal-control-token";

    let server_state = Arc::new(MockTunnelServerState {
        expected_token: token.to_owned(),
        expected_computer_id: comp_id,
        accept_ws: AtomicBool::new(true),
        echo_addr,
        http_addr,
        initial_route: Mutex::new(ControlMessage::Route {
            sequence: 1,
            deployment_id: Uuid::now_v7().to_string(),
            mode: "machine".to_owned(),
            machine_id: Some("host-mac-1".to_owned()),
            revision: 1,
            source_order: vec!["host-mac-1".to_owned(), "server".to_owned()],
            epoch: "epoch-1".to_owned(),
            stream_window: 65_536,
            available: true,
        }),
        applied_epochs: AsyncMutex::new(Vec::new()),
        window_frames_from_client: AtomicUsize::new(0),
        window_frames_to_client: AtomicUsize::new(0),
        open_frames_seen: AtomicUsize::new(0),
        active_ws_tx: AsyncMutex::new(None),
    });

    let ws_app = Router::new()
        .route("/api/internal/browser-network/ws", get(mock_ws_handler))
        .with_state(Arc::clone(&server_state));
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(ws_listener, ws_app).await.unwrap();
    });

    // 3. Boot ComputerAppState + real BrowserTunnelClient wired into shared BrowserNetworkState
    let comp_state = ComputerAppState::initialize(
        token.to_owned(),
        tmp.path().join("workspace"),
        tmp.path().join("state"),
        tmp.path().join("box-store"),
    )
    .unwrap();

    let mut cfg = BrowserTunnelConfig::new(
        format!("ws://{ws_addr}/api/internal/browser-network/ws"),
        token,
    );
    cfg.computer_id = Some(comp_id);
    cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg.reconnect_initial_ms = 50;
    cfg.reconnect_max_ms = 200;

    let cancel = CancellationToken::new();
    let handle = spawn_browser_tunnel(
        cfg,
        Arc::clone(&comp_state.browser_network_state),
        cancel.clone(),
    )
    .await
    .unwrap();

    let route = handle
        .wait_for_route(
            Duration::from_secs(3),
            |r| matches!(r, RouteDecision::Machine { epoch, .. } if epoch == "epoch-1"),
        )
        .await
        .unwrap();
    assert!(matches!(route, RouteDecision::Machine { .. }));

    // Verify Control::Applied reached server
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        server_state
            .applied_epochs
            .lock()
            .await
            .iter()
            .any(|e| e == "epoch-1")
    );

    // 4. Verify `:8790` /v1/browser-network and /v1/health reflect live tunnel status
    let comp_router = build_computer_router(comp_state.clone());
    let bn_resp = comp_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/browser-network")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bn_resp.status(), StatusCode::OK);
    let bn_json: Value =
        serde_json::from_slice(&to_bytes(bn_resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(bn_json["ready"], true);
    assert_eq!(bn_json["wsConnected"], true);
    assert_eq!(bn_json["mode"], "device");
    assert_eq!(bn_json["activeSource"], "host-mac-1");
    assert_eq!(bn_json["routeEpoch"], "epoch-1");
    assert_eq!(bn_json["socks5Port"], handle.socks5_addr().port());

    let health_resp = comp_router
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health_json: Value = serde_json::from_slice(
        &to_bytes(health_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(health_json["browserNetwork"]["wsConnected"], true);
    assert_eq!(
        health_json["browserNetwork"]["socks5Port"],
        handle.socks5_addr().port()
    );

    // 5. Real HTTP GET + POST over SOCKS5 via reqwest (Domain ATYP 0x03)
    let socks_client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://{}", handle.socks5_addr())).unwrap())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let ping_body = socks_client
        .get("http://example.com/ping")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(ping_body, "pong-from-http-target");

    // 6. Large payload (> 64 KiB stream_window) verifying bidirectional Window flow control
    //    across IPv4 (0x01) and IPv6 (0x04) SOCKS5 CONNECT framing
    let big_payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    let (rep_v4, mut sock_v4) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_eq!(rep_v4, 0x00, "IPv4 SOCKS5 CONNECT must succeed");

    let send_data = big_payload.clone();
    let (mut r_v4, mut w_v4) = sock_v4.split();
    let write_fut = async {
        w_v4.write_all(&send_data).await.unwrap();
        w_v4.shutdown().await.unwrap();
    };
    let mut received = Vec::with_capacity(big_payload.len());
    let read_fut = async {
        r_v4.read_to_end(&mut received).await.unwrap();
    };
    tokio::join!(write_fut, read_fut);
    assert_eq!(received.len(), big_payload.len());
    assert_eq!(received, big_payload);

    // Confirm real Window credit frames were exchanged in BOTH directions
    assert!(
        server_state.window_frames_to_client.load(Ordering::Relaxed) >= 3,
        "Provider->client Window frames must flow for 256 KiB payload over 64 KiB window"
    );
    assert!(
        server_state
            .window_frames_from_client
            .load(Ordering::Relaxed)
            >= 3,
        "Client->provider Window frames must flow for 256 KiB response"
    );

    // Quick IPv6 SOCKS5 ATYP 0x04 CONNECT round-trip
    let v6_ip: std::net::Ipv6Addr = "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap();
    let (rep_v6, mut sock_v6) =
        socks5_raw_connect(handle.socks5_addr(), 0x04, &v6_ip.octets(), 9000).await;
    assert_eq!(rep_v6, 0x00, "IPv6 SOCKS5 CONNECT must succeed");
    sock_v6.write_all(b"ipv6-tunnel-ok").await.unwrap();
    let mut v6_buf = [0u8; 14];
    sock_v6.read_exact(&mut v6_buf).await.unwrap();
    assert_eq!(&v6_buf, b"ipv6-tunnel-ok");

    handle.shutdown().await;
}

#[tokio::test]
async fn fp054_invalidate_epoch_fencing_ws_drop_fail_closed_and_auto_reconnect() {
    let echo_addr = spawn_echo_server().await;
    let http_addr = spawn_http_target_server().await;
    let comp_id = Uuid::now_v7();
    let token = "fence-token";

    let server_state = Arc::new(MockTunnelServerState {
        expected_token: token.to_owned(),
        expected_computer_id: comp_id,
        accept_ws: AtomicBool::new(true),
        echo_addr,
        http_addr,
        initial_route: Mutex::new(ControlMessage::Route {
            sequence: 1,
            deployment_id: Uuid::now_v7().to_string(),
            mode: "device".to_owned(),
            machine_id: Some("host-mac-2".to_owned()),
            revision: 1,
            source_order: vec!["host-mac-2".to_owned(), "server".to_owned()],
            epoch: "epoch-fence-1".to_owned(),
            stream_window: 65_536,
            available: true,
        }),
        applied_epochs: AsyncMutex::new(Vec::new()),
        window_frames_from_client: AtomicUsize::new(0),
        window_frames_to_client: AtomicUsize::new(0),
        open_frames_seen: AtomicUsize::new(0),
        active_ws_tx: AsyncMutex::new(None),
    });

    let ws_app = Router::new()
        .route(
            "/api/internal/browser-network/channel",
            get(mock_ws_handler),
        )
        .with_state(Arc::clone(&server_state));
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(ws_listener, ws_app).await.unwrap();
    });

    let direct_hits = Arc::new(AtomicUsize::new(0));
    let direct_dialer = Arc::new(CountingDirectDialer {
        hits: Arc::clone(&direct_hits),
        redirect: echo_addr,
    });

    let mut cfg = BrowserTunnelConfig::new(format!("http://{ws_addr}"), token);
    cfg.computer_id = Some(comp_id);
    cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg.fail_closed_on_tunnel_drop = true;
    cfg.reconnect_initial_ms = 40;
    cfg.reconnect_max_ms = 120;

    let shared = Arc::new(Mutex::new(BrowserNetworkState::default()));
    let cancel = CancellationToken::new();
    let handle = spawn_browser_tunnel_with_dialer(cfg, shared, direct_dialer, cancel)
        .await
        .unwrap();

    handle
        .wait_for_route(
            Duration::from_secs(3),
            |r| matches!(r, RouteDecision::Machine { epoch, .. } if epoch == "epoch-fence-1"),
        )
        .await
        .unwrap();

    // Open an active long-lived SOCKS5 stream
    let (rep, mut live_sock) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_eq!(rep, 0x00);
    live_sock.write_all(b"alive").await.unwrap();
    let mut b = [0u8; 5];
    live_sock.read_exact(&mut b).await.unwrap();
    assert_eq!(&b, b"alive");

    // 1. Send `Control::Invalidate` WITHOUT a replacement `Route` -> immediate fence + Fail-Closed!
    let ws_tx = server_state.active_ws_tx.lock().await.clone().unwrap();
    ws_tx
        .send(ServerCmd::SendFrame(
            MuxFrame::control_json(&ControlMessage::Invalidate { sequence: 2 }).unwrap(),
        ))
        .await
        .unwrap();

    // In-flight stream MUST terminate promptly
    let mut eof_buf = [0u8; 16];
    let read_after_inv = tokio::time::timeout(Duration::from_secs(2), live_sock.read(&mut eof_buf))
        .await
        .expect("in-flight stream must terminate immediately on Invalidate");
    assert!(
        matches!(read_after_inv, Ok(0) | Err(_)),
        "Expected EOF or reset after Invalidate, got {read_after_inv:?}"
    );

    // Send a stale Data frame for old stream 1 -> MUST be dropped and counted
    ws_tx
        .send(ServerCmd::SendFrame(
            MuxFrame::data(1, b"stale-old-epoch".to_vec()).unwrap(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(handle.status().await.stale_frames_dropped >= 1);

    // New SOCKS5 CONNECT while invalidated MUST be rejected Fail-Closed (ZERO direct leak!)
    let (rep_blocked, _) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_ne!(
        rep_blocked, 0x00,
        "New SOCKS5 CONNECT must fail-closed while invalidated"
    );
    assert_eq!(
        direct_hits.load(Ordering::SeqCst),
        0,
        "Fail-closed MUST NOT silently leak to direct dial"
    );

    // 2. Push Route(epoch-fence-2), open stream, then KILL WS tunnel & pause accepts!
    ws_tx
        .send(ServerCmd::SendFrame(
            MuxFrame::control_json(&ControlMessage::Route {
                sequence: 3,
                deployment_id: Uuid::now_v7().to_string(),
                mode: "device".to_owned(),
                machine_id: Some("host-mac-2".to_owned()),
                revision: 2,
                source_order: vec!["host-mac-2".to_owned(), "server".to_owned()],
                epoch: "epoch-fence-2".to_owned(),
                stream_window: 65_536,
                available: true,
            })
            .unwrap(),
        ))
        .await
        .unwrap();
    handle
        .wait_for_route(
            Duration::from_secs(2),
            |r| matches!(r, RouteDecision::Machine { epoch, .. } if epoch == "epoch-fence-2"),
        )
        .await
        .unwrap();

    let (rep2, mut live_sock2) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_eq!(rep2, 0x00);

    // Disable new WS accepts and update next Route to epoch-fence-3, then kill active WS
    server_state.accept_ws.store(false, Ordering::SeqCst);
    *server_state.initial_route.lock().unwrap() = ControlMessage::Route {
        sequence: 10,
        deployment_id: Uuid::now_v7().to_string(),
        mode: "device".to_owned(),
        machine_id: Some("host-mac-2".to_owned()),
        revision: 3,
        source_order: vec!["host-mac-2".to_owned(), "server".to_owned()],
        epoch: "epoch-fence-3".to_owned(),
        stream_window: 65_536,
        available: true,
    };
    ws_tx.send(ServerCmd::CloseWs).await.unwrap();

    // In-flight stream MUST terminate immediately on WS drop
    let read_after_drop =
        tokio::time::timeout(Duration::from_secs(2), live_sock2.read(&mut eof_buf))
            .await
            .expect("in-flight stream must terminate immediately on WS tunnel drop");
    assert!(matches!(read_after_drop, Ok(0) | Err(_)));

    let st_down = handle.status().await;
    assert!(!st_down.ws_connected);
    assert!(st_down.fail_closed);

    // New SOCKS5 request while WS is down MUST be rejected Fail-Closed with ZERO direct leak!
    let (rep_down, _) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_ne!(rep_down, 0x00);
    assert_eq!(direct_hits.load(Ordering::SeqCst), 0);

    // 3. Re-enable WS accepts -> exponential backoff auto-reconnects & syncs epoch-fence-3!
    server_state.accept_ws.store(true, Ordering::SeqCst);
    handle
        .wait_for_route(
            Duration::from_secs(3),
            |r| matches!(r, RouteDecision::Machine { epoch, .. } if epoch == "epoch-fence-3"),
        )
        .await
        .unwrap();

    let (rep3, mut sock3) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_eq!(rep3, 0x00);
    sock3.write_all(b"recovered-ok").await.unwrap();
    let mut rec_buf = [0u8; 12];
    sock3.read_exact(&mut rec_buf).await.unwrap();
    assert_eq!(&rec_buf, b"recovered-ok");

    handle.shutdown().await;
}

#[tokio::test]
async fn fp054_server_mode_direct_egress_enforces_public_only_and_network_policy() {
    let echo_addr = spawn_echo_server().await;
    let http_addr = spawn_http_target_server().await;
    let comp_id = Uuid::now_v7();
    let token = "server-mode-token";

    let server_state = Arc::new(MockTunnelServerState {
        expected_token: token.to_owned(),
        expected_computer_id: comp_id,
        accept_ws: AtomicBool::new(true),
        echo_addr,
        http_addr,
        initial_route: Mutex::new(ControlMessage::Route {
            sequence: 1,
            deployment_id: Uuid::now_v7().to_string(),
            mode: "server".to_owned(),
            machine_id: None,
            revision: 1,
            source_order: vec!["server".to_owned()],
            epoch: "epoch-server-only".to_owned(),
            stream_window: 65_536,
            available: true,
        }),
        applied_epochs: AsyncMutex::new(Vec::new()),
        window_frames_from_client: AtomicUsize::new(0),
        window_frames_to_client: AtomicUsize::new(0),
        open_frames_seen: AtomicUsize::new(0),
        active_ws_tx: AsyncMutex::new(None),
    });

    let ws_app = Router::new()
        .route(
            "/api/internal/browser-network/channel",
            get(mock_ws_handler),
        )
        .with_state(Arc::clone(&server_state));
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(ws_listener, ws_app).await.unwrap();
    });

    // Part A: Production PublicOnlyDirectDialer strictly blocks loopback & unlisted private targets
    let mut cfg_prod = BrowserTunnelConfig::new(format!("http://{ws_addr}"), token);
    cfg_prod.computer_id = Some(comp_id);
    cfg_prod.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let handle_prod = spawn_browser_tunnel(
        cfg_prod,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    handle_prod
        .wait_for_route(Duration::from_secs(3), |r| {
            matches!(r, RouteDecision::Server { .. })
        })
        .await
        .unwrap();

    // 127.0.0.1 -> blocked with SOCKS5 NOT_ALLOWED (0x02)
    let (rep_lo, _) = socks5_raw_connect(
        handle_prod.socks5_addr(),
        0x01,
        &[127, 0, 0, 1],
        echo_addr.port(),
    )
    .await;
    assert_eq!(rep_lo, 0x02, "Loopback IPv4 must be blocked by Public-Only");

    // 10.0.0.5 -> blocked with 0x02 (default Allowlist has empty rules)
    let (rep_priv, _) =
        socks5_raw_connect(handle_prod.socks5_addr(), 0x01, &[10, 0, 0, 5], 80).await;
    assert_eq!(
        rep_priv, 0x02,
        "Private RFC1918 IP must be blocked by default Allowlist"
    );

    // localhost -> blocked with 0x02
    let mut dom = vec![b"localhost".len() as u8];
    dom.extend_from_slice(b"localhost");
    let (rep_lh, _) =
        socks5_raw_connect(handle_prod.socks5_addr(), 0x03, &dom, echo_addr.port()).await;
    assert_eq!(
        rep_lh, 0x02,
        "localhost domain must be blocked by Public-Only"
    );

    // ZERO Open frames sent over WS in server mode
    assert_eq!(server_state.open_frames_seen.load(Ordering::Relaxed), 0);
    handle_prod.shutdown().await;

    // Part B: Direct egress routes traffic directly without touching WS Open frames
    let direct_hits = Arc::new(AtomicUsize::new(0));
    let mut cfg_dir = BrowserTunnelConfig::new(format!("http://{ws_addr}"), token);
    cfg_dir.computer_id = Some(comp_id);
    cfg_dir.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let handle_dir = spawn_browser_tunnel_with_dialer(
        cfg_dir,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        Arc::new(CountingDirectDialer {
            hits: Arc::clone(&direct_hits),
            redirect: echo_addr,
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    handle_dir
        .wait_for_route(Duration::from_secs(3), |r| {
            matches!(r, RouteDecision::Server { .. })
        })
        .await
        .unwrap();

    let (rep_ok, mut sock_ok) =
        socks5_raw_connect(handle_dir.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_eq!(rep_ok, 0x00);
    sock_ok.write_all(b"direct-server-ok").await.unwrap();
    let mut buf = [0u8; 16];
    sock_ok.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"direct-server-ok");
    assert_eq!(direct_hits.load(Ordering::SeqCst), 1);
    assert_eq!(server_state.open_frames_seen.load(Ordering::Relaxed), 0);

    handle_dir.shutdown().await;
}

/// Spawn a TCP server that waits for the client to half-close (EOF / `Fin`) BEFORE streaming back
/// a multi-chunk 128 KiB payload (`P2-7`).
async fn spawn_half_close_responder_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut req_bytes = Vec::new();
                if sock.read_to_end(&mut req_bytes).await.is_err() {
                    return;
                }
                // Only after observing client FIN, stream back a deterministic 128 KiB payload
                // prefixed with the client's request bytes in multiple chunks.
                let mut reply = Vec::with_capacity(req_bytes.len() + 128 * 1024);
                reply.extend_from_slice(&req_bytes);
                reply.extend_from_slice(b"::POST-FIN::");
                for i in 0..(128 * 1024usize) {
                    reply.push((i % 241) as u8);
                }
                for chunk in reply.chunks(16 * 1024) {
                    if sock.write_all(chunk).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let _ = sock.shutdown().await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn fp054_p2_7_half_close_fin_continues_receiving_downlink_and_p2_6_skips_applied_on_unavailable()
 {
    let half_close_addr = spawn_half_close_responder_server().await;
    let http_addr = spawn_http_target_server().await;
    let comp_id = Uuid::now_v7();
    let token = "half-close-token";

    let server_state = Arc::new(MockTunnelServerState {
        expected_token: token.to_owned(),
        expected_computer_id: comp_id,
        accept_ws: AtomicBool::new(true),
        echo_addr: half_close_addr,
        http_addr,
        initial_route: Mutex::new(ControlMessage::Route {
            sequence: 1,
            deployment_id: Uuid::now_v7().to_string(),
            mode: "device".to_owned(),
            machine_id: Some("host-half-close".to_owned()),
            revision: 1,
            source_order: vec!["host-half-close".to_owned(), "server".to_owned()],
            epoch: "epoch-half-close-1".to_owned(),
            stream_window: 65_536,
            available: true,
        }),
        applied_epochs: AsyncMutex::new(Vec::new()),
        window_frames_from_client: AtomicUsize::new(0),
        window_frames_to_client: AtomicUsize::new(0),
        open_frames_seen: AtomicUsize::new(0),
        active_ws_tx: AsyncMutex::new(None),
    });

    let ws_app = Router::new()
        .route(
            "/api/internal/browser-network/channel",
            get(mock_ws_handler),
        )
        .with_state(Arc::clone(&server_state));
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(ws_listener, ws_app).await.unwrap();
    });

    let mut cfg = BrowserTunnelConfig::new(format!("http://{ws_addr}"), token);
    cfg.computer_id = Some(comp_id);
    cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let handle = spawn_browser_tunnel(
        cfg,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    handle
        .wait_for_route(
            Duration::from_secs(3),
            |r| matches!(r, RouteDecision::Machine { epoch, .. } if epoch == "epoch-half-close-1"),
        )
        .await
        .unwrap();

    // 1. P2-7: Send request bytes, then half-close write side (`shutdown` -> MuxFrame::Fin).
    //    Remote server ONLY writes its 128 KiB response AFTER receiving EOF; verify complete read!
    let (rep, mut sock) =
        socks5_raw_connect(handle.socks5_addr(), 0x01, &[93, 184, 216, 34], 9000).await;
    assert_eq!(rep, 0x00);

    let req_payload = b"client-request-before-fin";
    sock.write_all(req_payload).await.unwrap();
    sock.shutdown().await.unwrap();

    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut response))
        .await
        .expect("downlink after client FIN must complete promptly")
        .unwrap();

    let mut expected = Vec::with_capacity(req_payload.len() + 12 + 128 * 1024);
    expected.extend_from_slice(req_payload);
    expected.extend_from_slice(b"::POST-FIN::");
    for i in 0..(128 * 1024usize) {
        expected.push((i % 241) as u8);
    }
    assert_eq!(response.len(), expected.len());
    assert_eq!(response, expected);

    // 2. P2-6: Sending `Route { available: false }` MUST transition to Unavailable and MUST NOT
    //    send `Control::Applied` for that unavailable epoch!
    let ws_tx = server_state.active_ws_tx.lock().await.clone().unwrap();
    ws_tx
        .send(ServerCmd::SendFrame(
            MuxFrame::control_json(&ControlMessage::Route {
                sequence: 2,
                deployment_id: Uuid::now_v7().to_string(),
                mode: "device".to_owned(),
                machine_id: Some("host-half-close".to_owned()),
                revision: 2,
                source_order: vec!["host-half-close".to_owned(), "server".to_owned()],
                epoch: "epoch-unavailable-should-not-apply".to_owned(),
                stream_window: 65_536,
                available: false,
            })
            .unwrap(),
        ))
        .await
        .unwrap();

    handle
        .wait_for_route(Duration::from_secs(3), |r| {
            matches!(r, RouteDecision::Unavailable { .. })
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let applied = server_state.applied_epochs.lock().await.clone();
    assert!(
        applied.iter().any(|e| e == "epoch-half-close-1"),
        "Valid available route must send Control::Applied"
    );
    assert!(
        !applied
            .iter()
            .any(|e| e == "epoch-unavailable-should-not-apply"),
        "Unavailable route must NEVER send Control::Applied"
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn fp054_p1_1_startup_socks5_bind_failure_enforces_fail_closed_and_locks_blackhole_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let state = ComputerAppState::initialize(
        "p1-1-token".to_owned(),
        tmp.path().join("workspace"),
        tmp.path().join("state"),
        tmp.path().join("box-store"),
    )
    .unwrap();

    // Hold a local port so SOCKS5 bind deterministically fails with EADDRINUSE
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied_addr = occupied.local_addr().unwrap();

    // 1. Default fail_closed_on_tunnel_drop = true -> MUST return Err, mark state fail_closed,
    //    and pin Chromium to FAIL_CLOSED_BLACKHOLE_PROXY (NEVER None / fail-open)!
    let mut cfg_fc =
        BrowserTunnelConfig::new("ws://127.0.0.1:1/api/internal/browser-network/ws", "tok");
    cfg_fc.socks5_bind_addr = occupied_addr;
    cfg_fc.fail_closed_on_tunnel_drop = true;

    let res = start_configured_browser_tunnel(cfg_fc, &state, CancellationToken::new()).await;
    assert!(
        res.is_err(),
        "Tunnel startup bind failure under fail-closed policy must return Err"
    );
    assert_eq!(
        state.browser_runtime.socks5_proxy().as_deref(),
        Some(FAIL_CLOSED_BLACKHOLE_PROXY),
        "Chromium proxy must be locked to unreachable blackhole instead of fail-open None"
    );
    let net_snap = state.browser_network_state.lock().unwrap().clone();
    assert!(!net_snap.ready);
    assert!(net_snap.fail_closed);
    assert_eq!(net_snap.mode, "fail_closed");

    // 2. Explicit fail_closed_on_tunnel_drop = false -> degrades cleanly with Ok(None)
    let state_open = ComputerAppState::initialize(
        "p1-1-token".to_owned(),
        tmp.path().join("workspace2"),
        tmp.path().join("state2"),
        tmp.path().join("box-store2"),
    )
    .unwrap();
    let mut cfg_open =
        BrowserTunnelConfig::new("ws://127.0.0.1:1/api/internal/browser-network/ws", "tok");
    cfg_open.socks5_bind_addr = occupied_addr;
    cfg_open.fail_closed_on_tunnel_drop = false;

    let res_open =
        start_configured_browser_tunnel(cfg_open, &state_open, CancellationToken::new()).await;
    assert!(matches!(res_open, Ok(None)));

    drop(occupied);
}
