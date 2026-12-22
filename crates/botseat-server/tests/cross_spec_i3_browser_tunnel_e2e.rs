//! Cross-Spec Wave I3 End-to-End Integration Tests (`Spec 007 FP-054` <-> `Spec 013 FP-092`):
//!
//! Full real data plane chain with ZERO mock WS or fake client shortcuts:
//! **Real `BrowserTunnelClient` (SOCKS5 proxy) -> Real `botseat-server` 12-byte binary WS relay (PG17)
//!  -> Real `BrowserNetworkProviderEngine` (host machine) -> Real local TCP/HTTP target server**.
//!
//! Verifies:
//! 1. Full data plane HTTP + large payload (> 128 KiB window flow control) + `NetworkProbeRunner` over SOCKS5;
//! 2. Epoch fencing, provider drop failover/recovery, and WS kill-switch Fail-Closed (zero silent direct leak)
//!    with automatic exponential-backoff reconnect;
//! 3. Strict Public-Only enforcement on real host provider & enterprise high-isolation/dedicated computer
//!    anti-proliferation (`Route(mode="server")` forced, zero traversal through employee host);
//! 4. Multi-computer concurrent streams through a single shared host provider with 100% isolation and zero cross-talk.

mod common;

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use botseat_computer::browser_tunnel::{
    BrowserTunnelConfig, DirectEgressDialer, RouteDecision, spawn_browser_tunnel,
    spawn_browser_tunnel_with_dialer,
};
use botseat_computer::network::{BrowserNetworkState, NetworkProbeRunner};
use botseat_core::CoreError;
use botseat_core::enums::{
    ComputerLifecycleState, ComputerRole, HostDeviceKind, PasswordAlgo, ServerKind, SpaceType,
};
use botseat_core::host_bridge::DEFAULT_STREAM_WINDOW;
use botseat_core::models::{Computer, User};
use botseat_core::network_policy::ComputerNetworkPolicy;
use botseat_core::new_uuid_v7;
use botseat_db::{ComputersRepo, IdentityRepo, run_migrations};
use botseat_host_bridge::MachineEnrollmentClient;
use botseat_host_bridge::browser_network::{
    BrowserNetworkProviderConfig, BrowserNetworkProviderEngine, DnsResolver, NetworkConsentStore,
    TcpDialer,
};
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_server::auth::session::issue_local_session;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct StaticPublicDns(IpAddr);

#[async_trait]
impl DnsResolver for StaticPublicDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, CoreError> {
        Ok(vec![self.0])
    }
}

struct CountingLoopbackDialer {
    target: SocketAddr,
    hits: Arc<AtomicUsize>,
}

#[async_trait]
impl TcpDialer for CountingLoopbackDialer {
    async fn connect(&self, _addr: SocketAddr) -> Result<TcpStream, CoreError> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        let stream = TcpStream::connect(self.target)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }
}

struct CountingDirectEgressDialer {
    target: SocketAddr,
    hits: Arc<AtomicUsize>,
}

#[async_trait]
impl DirectEgressDialer for CountingDirectEgressDialer {
    async fn connect(
        &self,
        host: &str,
        _port: u16,
        _policy: &ComputerNetworkPolicy,
        _cancel: &CancellationToken,
    ) -> Result<TcpStream, CoreError> {
        // Still reject explicit private/loopback literals before redirecting public hostnames
        botseat_core::host_bridge::canonicalize_public_host(host)?;
        self.hits.fetch_add(1, Ordering::SeqCst);
        let stream = TcpStream::connect(self.target)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }
}

async fn seed_user_and_token(pool: &sqlx::PgPool, username: &str) -> (String, String) {
    let now = Utc::now();
    let uid = format!("usr-{}", new_uuid_v7());
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: uid.clone(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: None,
            account_source: "local".into(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_sess, raw_tok) = issue_local_session(pool, &uid).await.unwrap();
    (uid, raw_tok)
}

async fn spawn_server(pool: sqlx::PgPool, enterprise: bool) -> (SocketAddr, AppState, String) {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.keep());
    if enterprise {
        cfg.space_env.server_kind = ServerKind::EnterpriseEmployeeInstance;
        cfg.space_env.space_type = SpaceType::Enterprise;
        cfg.space_env.enterprise_id = Some("ent-cross-spec-i3".into());
        cfg.extra_mandatory_client_capabilities = Vec::new();
    }
    let control_tok = cfg.control_token.clone().unwrap();
    let state = AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let app = build_app(state.clone());
    let make_svc = axum::ServiceExt::<axum::extract::Request>::into_make_service(app);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, make_svc).await.unwrap();
    });
    (addr, state, control_tok)
}

async fn spawn_target_http_server() -> SocketAddr {
    let app = Router::new()
        .route("/hello", get(|| async { "cross-spec-i3-http-ok" }))
        .route(
            "/egress-ip",
            get(|| async {
                axum::Json(json!({
                    "ip": "203.0.113.42",
                    "country": "Testland",
                    "city": "TunnelCity",
                    "connection": { "isp": "HostBridgeISP" }
                }))
            }),
        )
        .route("/trace", get(|| async { "fl=test\nip=203.0.113.42\n" }))
        .route(
            "/echo",
            post(|headers: HeaderMap, body: Bytes| async move {
                let tag = headers
                    .get("x-client-tag")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("none")
                    .to_owned();
                let mut resp = axum::response::Response::new(axum::body::Body::from(body));
                resp.headers_mut()
                    .insert("x-echo-tag", tag.parse().unwrap());
                resp
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

async fn spawn_target_tcp_echo_server() -> SocketAddr {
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

/// Controllable TCP relay placed between `BrowserTunnelClient` and `botseat-server` so tests can
/// sever the live WS TCP connection mid-flight, hold it down, and re-enable it cleanly.
struct KillableTcpProxy {
    listen_addr: SocketAddr,
    enabled: Arc<AtomicBool>,
    active_conn_cancel: Arc<Mutex<CancellationToken>>,
    shutdown: CancellationToken,
}

impl KillableTcpProxy {
    async fn start(upstream: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listen_addr = listener.local_addr().unwrap();
        let enabled = Arc::new(AtomicBool::new(true));
        let active_conn_cancel = Arc::new(Mutex::new(CancellationToken::new()));
        let shutdown = CancellationToken::new();

        let en = Arc::clone(&enabled);
        let conn_tok_slot = Arc::clone(&active_conn_cancel);
        let sd = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = sd.cancelled() => break,
                    acc = listener.accept() => {
                        let Ok((mut downstream, _)) = acc else { break };
                        if !en.load(Ordering::SeqCst) {
                            drop(downstream);
                            continue;
                        }
                        let conn_tok = conn_tok_slot.lock().unwrap().clone();
                        tokio::spawn(async move {
                            let Ok(mut up) = TcpStream::connect(upstream).await else {
                                return;
                            };
                            tokio::select! {
                                biased;
                                _ = conn_tok.cancelled() => {}
                                _ = tokio::io::copy_bidirectional(&mut downstream, &mut up) => {}
                            }
                        });
                    }
                }
            }
        });

        Self {
            listen_addr,
            enabled,
            active_conn_cancel,
            shutdown,
        }
    }

    fn kill_and_block(&self) {
        self.enabled.store(false, Ordering::SeqCst);
        let mut guard = self.active_conn_cancel.lock().unwrap();
        guard.cancel();
        *guard = CancellationToken::new();
    }

    fn resume(&self) {
        self.enabled.store(true, Ordering::SeqCst);
    }

    fn stop(&self) {
        self.kill_and_block();
        self.shutdown.cancel();
    }
}

async fn socks5_raw_connect_domain(
    proxy_addr: SocketAddr,
    host: &str,
    port: u16,
) -> (u8, TcpStream) {
    let mut sock = TcpStream::connect(proxy_addr).await.unwrap();
    sock.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut method_resp = [0u8; 2];
    sock.read_exact(&mut method_resp).await.unwrap();
    assert_eq!(method_resp, [0x05, 0x00]);

    let mut req = vec![0x05, 0x01, 0x00, 0x03, host.len() as u8];
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(&port.to_be_bytes());
    sock.write_all(&req).await.unwrap();

    let mut rep_hdr = [0u8; 4];
    sock.read_exact(&mut rep_hdr).await.unwrap();
    assert_eq!(rep_hdr[0], 0x05);
    let bind_len = match rep_hdr[3] {
        0x01 => 6,
        0x04 => 18,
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

async fn socks5_raw_connect_ipv4(
    proxy_addr: SocketAddr,
    octets: [u8; 4],
    port: u16,
) -> (u8, TcpStream) {
    let mut sock = TcpStream::connect(proxy_addr).await.unwrap();
    sock.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut method_resp = [0u8; 2];
    sock.read_exact(&mut method_resp).await.unwrap();
    assert_eq!(method_resp, [0x05, 0x00]);

    let mut req = vec![0x05, 0x01, 0x00, 0x01];
    req.extend_from_slice(&octets);
    req.extend_from_slice(&port.to_be_bytes());
    sock.write_all(&req).await.unwrap();

    let mut rep_hdr = [0u8; 4];
    sock.read_exact(&mut rep_hdr).await.unwrap();
    assert_eq!(rep_hdr[0], 0x05);
    let mut discard = [0u8; 6];
    sock.read_exact(&mut discard).await.unwrap();
    (rep_hdr[1], sock)
}

#[tokio::test]
async fn cross_spec_i3_full_data_plane_http_and_large_window_flow_control_pg17() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "Run via `bash scripts/test-db.sh -p botseat-server --test cross_spec_i3_browser_tunnel_e2e`"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_owner_id, bearer) = seed_user_and_token(&pool, "i3owner1").await;
    let (server_addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{server_addr}");

    let target_http = spawn_target_http_server().await;
    let provider_dial_hits = Arc::new(AtomicUsize::new(0));

    // 1. Enroll + start real BrowserNetworkProviderEngine (host machine M1)
    let m1 = Uuid::now_v7();
    let enroll = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = enroll
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "CrossSpec I3 Host Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = enroll.connect().await.unwrap();
    let dep_id = enroll.fetch_browser_network_identity().await.unwrap();

    let consent_dir = tempfile::tempdir().unwrap();
    let consent = NetworkConsentStore::open(consent_dir.path().join("consent.json")).unwrap();
    consent.set_consent(&base_url, dep_id, true).unwrap();

    let provider = Arc::new(BrowserNetworkProviderEngine::with_network(
        BrowserNetworkProviderConfig {
            server_url: base_url.clone(),
            machine_id: m1,
            credential: creds.credential.clone(),
            connection_id: conn_id,
            deployment_id: dep_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
        Arc::new(StaticPublicDns("93.184.216.34".parse().unwrap())),
        Arc::new(CountingLoopbackDialer {
            target: target_http,
            hits: Arc::clone(&provider_dial_hits),
        }),
    ));
    let provider_cancel = CancellationToken::new();
    let p_clone = Arc::clone(&provider);
    let p_cancel = provider_cancel.clone();
    let provider_task = tokio::spawn(async move {
        let _ = p_clone.run_session(Some(&consent), p_cancel).await;
    });

    // Wait for provider lease to register M1 on botseat-server
    for _ in 0..40 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(state.host_bridge.browser_network.has_provider(m1).await);

    // 2. Boot real botseat-computer BrowserTunnelClient + local SOCKS5 proxy (using `/ws` alias!)
    let comp_id = Uuid::now_v7();
    let mut tunnel_cfg = BrowserTunnelConfig::new(
        format!("ws://{server_addr}/api/internal/browser-network/ws"),
        control_tok,
    );
    tunnel_cfg.computer_id = Some(comp_id);
    tunnel_cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let shared_net = Arc::new(Mutex::new(BrowserNetworkState::default()));
    let tunnel = spawn_browser_tunnel(
        tunnel_cfg,
        Arc::clone(&shared_net),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let active_route = tunnel
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { machine_id, .. } if machine_id == &m1.to_string())
        })
        .await
        .unwrap();
    assert!(matches!(active_route, RouteDecision::Machine { .. }));

    // 3. Real HTTP GET + large 320 KiB POST (> 128 KiB DEFAULT_STREAM_WINDOW) through SOCKS5!
    let socks_http = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://{}", tunnel.socks5_addr())).unwrap())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();

    let hello = socks_http
        .get("http://example.com/hello")
        .send()
        .await
        .unwrap();
    assert_eq!(hello.status(), 200);
    assert_eq!(hello.text().await.unwrap(), "cross-spec-i3-http-ok");

    let large_body: Vec<u8> = (0..(320 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    let post_resp = socks_http
        .post("http://example.com/echo")
        .header("x-client-tag", "large-window-test")
        .body(large_body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(post_resp.status(), 200);
    assert_eq!(
        post_resp.headers().get("x-echo-tag").unwrap(),
        "large-window-test"
    );
    let echoed_body = post_resp.bytes().await.unwrap();
    assert_eq!(echoed_body.len(), large_body.len());
    assert_eq!(echoed_body.as_ref(), large_body.as_slice());

    // 4. Verify `NetworkProbeRunner` routes egress probe cleanly through the active SOCKS5 tunnel!
    let probes = NetworkProbeRunner::with_endpoints(
        "http://example.com/egress-ip".to_owned(),
        "http://example.com/trace".to_owned(),
        "http://example.com/hello".to_owned(),
        "http://example.com/echo".to_owned(),
    );
    probes.set_socks5_proxy(Some(tunnel.socks5_addr()));
    let egress = probes.probe_egress(true).await.unwrap();
    assert_eq!(egress.ip.as_deref(), Some("203.0.113.42"));
    assert_eq!(egress.isp.as_deref(), Some("HostBridgeISP"));
    assert!(egress.secondary_reachable);

    assert!(
        provider_dial_hits.load(Ordering::SeqCst) >= 2,
        "All HTTP & probe traffic must traverse real BrowserNetworkProviderEngine (keep-alive pooled across 2 clients)"
    );

    tunnel.shutdown().await;
    provider_cancel.cancel();
    let _ = provider_task.await;
}

#[tokio::test]
async fn cross_spec_i3_epoch_fencing_kill_tunnel_fail_closed_and_recovery_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_owner_id, bearer) = seed_user_and_token(&pool, "i3fence").await;
    let (server_addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{server_addr}");
    let http = reqwest::Client::new();

    let echo_addr = spawn_target_tcp_echo_server().await;
    let provider_hits = Arc::new(AtomicUsize::new(0));
    let direct_hits = Arc::new(AtomicUsize::new(0));

    // Enroll M1 and run real provider engine
    let m1 = Uuid::now_v7();
    let enroll = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = enroll
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Fence Test Host".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = enroll.connect().await.unwrap();
    let dep_id = enroll.fetch_browser_network_identity().await.unwrap();

    let start_provider = |cred: String, cid: Uuid, hits: Arc<AtomicUsize>| {
        let base = base_url.clone();
        let eng = Arc::new(BrowserNetworkProviderEngine::with_network(
            BrowserNetworkProviderConfig {
                server_url: base,
                machine_id: m1,
                credential: cred,
                connection_id: cid,
                deployment_id: dep_id,
                max_window: DEFAULT_STREAM_WINDOW,
            },
            Arc::new(StaticPublicDns("93.184.216.34".parse().unwrap())),
            Arc::new(CountingLoopbackDialer {
                target: echo_addr,
                hits,
            }),
        ));
        let cancel = CancellationToken::new();
        let c = cancel.clone();
        let task = tokio::spawn(async move {
            let _ = eng.run_session(None, c).await;
        });
        (cancel, task)
    };

    let (prov_cancel1, prov_task1) = start_provider(
        creds.credential.clone(),
        conn_id,
        Arc::clone(&provider_hits),
    );
    for _ in 0..40 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Place a real controllable TCP kill-switch between BrowserTunnelClient and botseat-server
    let ws_proxy = KillableTcpProxy::start(server_addr).await;

    let mut cfg = BrowserTunnelConfig::new(
        format!(
            "ws://{}/api/internal/browser-network/channel",
            ws_proxy.listen_addr
        ),
        control_tok,
    );
    cfg.computer_id = Some(Uuid::now_v7());
    cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg.fail_closed_on_tunnel_drop = true;
    cfg.reconnect_initial_ms = 50;
    cfg.reconnect_max_ms = 200;

    let tunnel = spawn_browser_tunnel_with_dialer(
        cfg,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        Arc::new(CountingDirectEgressDialer {
            target: echo_addr,
            hits: Arc::clone(&direct_hits),
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let route1 = tunnel
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { machine_id, .. } if machine_id == &m1.to_string())
        })
        .await
        .unwrap();
    let epoch1 = match route1 {
        RouteDecision::Machine { epoch, .. } => epoch,
        other => panic!("Expected Machine route, got {other:?}"),
    };

    // --- Part A: Kill host provider mid-stream -> immediate epoch fence & failover, then recover ---
    let (rep_a, mut sock_a) =
        socks5_raw_connect_domain(tunnel.socks5_addr(), "example.com", 9000).await;
    assert_eq!(rep_a, 0x00);
    sock_a.write_all(b"before-provider-drop").await.unwrap();
    let mut buf_a = [0u8; 20];
    sock_a.read_exact(&mut buf_a).await.unwrap();
    assert_eq!(&buf_a, b"before-provider-drop");

    // Abruptly disconnect host provider M1
    prov_cancel1.cancel();
    let _ = prov_task1.await;

    // In-flight SOCKS5 stream MUST terminate immediately upon epoch fence
    let mut eof = [0u8; 16];
    let after_prov_drop = tokio::time::timeout(Duration::from_secs(3), sock_a.read(&mut eof))
        .await
        .expect("in-flight stream must terminate immediately when provider drops");
    assert!(matches!(after_prov_drop, Ok(0) | Err(_)));

    // Server rotates routeEpoch and switches computer to `server`
    let route_after_drop = tunnel
        .wait_for_route(
            Duration::from_secs(3),
            |r| matches!(r, RouteDecision::Server { epoch, .. } if epoch != &epoch1),
        )
        .await
        .unwrap();
    assert!(matches!(route_after_drop, RouteDecision::Server { .. }));

    // Reconnect host provider M1 and trigger `/retry` so M1 resumes immediately
    let (prov_cancel2, prov_task2) = start_provider(
        creds.credential.clone(),
        conn_id,
        Arc::clone(&provider_hits),
    );
    for _ in 0..40 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let retry_resp = http
        .post(format!(
            "{base_url}/api/v0/server-settings/browser-network/retry"
        ))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(retry_resp.status(), 200);

    let route2 = tunnel
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { machine_id, epoch, .. } if machine_id == &m1.to_string() && epoch != &epoch1)
        })
        .await
        .unwrap();
    let epoch2 = match route2 {
        RouteDecision::Machine { epoch, .. } => epoch,
        other => panic!("Expected recovered Machine route, got {other:?}"),
    };
    assert_ne!(epoch2, epoch1);

    // --- Part B: Kill WS tunnel itself -> in-flight reset + Fail-Closed ZERO direct leak + auto-reconnect ---
    let (rep_b, mut sock_b) =
        socks5_raw_connect_domain(tunnel.socks5_addr(), "example.com", 9000).await;
    assert_eq!(rep_b, 0x00);
    sock_b.write_all(b"before-ws-kill").await.unwrap();
    let mut buf_b = [0u8; 14];
    sock_b.read_exact(&mut buf_b).await.unwrap();
    assert_eq!(&buf_b, b"before-ws-kill");

    let direct_before_kill = direct_hits.load(Ordering::SeqCst);

    // Sever the TCP/WS link and block reconnects temporarily
    ws_proxy.kill_and_block();

    // Active SOCKS5 stream MUST reset immediately
    let after_ws_kill = tokio::time::timeout(Duration::from_secs(3), sock_b.read(&mut eof))
        .await
        .expect("in-flight stream must terminate immediately when WS tunnel is killed");
    assert!(matches!(after_ws_kill, Ok(0) | Err(_)));

    // Wait until BrowserTunnelClient transitions into Fail-Closed Unavailable state
    tunnel
        .wait_for_route(Duration::from_secs(3), |r| {
            matches!(r, RouteDecision::Unavailable { .. })
        })
        .await
        .unwrap();
    let st_down = tunnel.status().await;
    assert!(!st_down.ws_connected);
    assert!(st_down.fail_closed);

    // New SOCKS5 request MUST be rejected Fail-Closed with ZERO silent direct fallback!
    let (rep_fail_closed, _) =
        socks5_raw_connect_domain(tunnel.socks5_addr(), "example.com", 9000).await;
    assert_ne!(
        rep_fail_closed, 0x00,
        "SOCKS5 CONNECT must be rejected fail-closed while WS tunnel is dead"
    );
    assert_eq!(
        direct_hits.load(Ordering::SeqCst),
        direct_before_kill,
        "ZERO direct egress leakage permitted while tunnel is down"
    );

    // Restore WS link -> BrowserTunnelClient auto-reconnects via exponential backoff and syncs Route!
    ws_proxy.resume();
    tunnel
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { machine_id, .. } if machine_id == &m1.to_string())
        })
        .await
        .unwrap();

    let (rep_rec, mut sock_rec) =
        socks5_raw_connect_domain(tunnel.socks5_addr(), "example.com", 9000).await;
    assert_eq!(rep_rec, 0x00);
    sock_rec.write_all(b"after-ws-reconnect").await.unwrap();
    let mut buf_rec = [0u8; 18];
    sock_rec.read_exact(&mut buf_rec).await.unwrap();
    assert_eq!(&buf_rec, b"after-ws-reconnect");

    tunnel.shutdown().await;
    ws_proxy.stop();
    prov_cancel2.cancel();
    let _ = prov_task2.await;
}

#[tokio::test]
async fn cross_spec_i3_public_only_and_enterprise_high_isolation_anti_proliferation_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_user_and_token(&pool, "i3sec").await;
    let http = reqwest::Client::new();

    // --- Part A: Public-Only enforcement on real BrowserNetworkProviderEngine ---
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let target_http = spawn_target_http_server().await;
    let provider_hits = Arc::new(AtomicUsize::new(0));

    let m1 = Uuid::now_v7();
    let enroll = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = enroll
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "PublicOnly Host".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = enroll.connect().await.unwrap();
    let dep_id = enroll.fetch_browser_network_identity().await.unwrap();

    let provider = Arc::new(BrowserNetworkProviderEngine::with_network(
        BrowserNetworkProviderConfig {
            server_url: base_url.clone(),
            machine_id: m1,
            credential: creds.credential.clone(),
            connection_id: conn_id,
            deployment_id: dep_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
        Arc::new(StaticPublicDns("93.184.216.34".parse().unwrap())),
        Arc::new(CountingLoopbackDialer {
            target: target_http,
            hits: Arc::clone(&provider_hits),
        }),
    ));
    let prov_cancel = CancellationToken::new();
    let p_c = prov_cancel.clone();
    let p_eng = Arc::clone(&provider);
    let prov_task = tokio::spawn(async move {
        let _ = p_eng.run_session(None, p_c).await;
    });
    for _ in 0..40 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let mut cfg = BrowserTunnelConfig::new(format!("http://{addr}"), control_tok);
    cfg.computer_id = Some(Uuid::now_v7());
    cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let tunnel = spawn_browser_tunnel(
        cfg,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    tunnel
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { .. })
        })
        .await
        .unwrap();

    // Private & loopback destinations MUST be blocked with SOCKS5 NOT_ALLOWED (0x02) by real provider!
    let (rep_lo, _) =
        socks5_raw_connect_ipv4(tunnel.socks5_addr(), [127, 0, 0, 1], target_http.port()).await;
    assert_eq!(
        rep_lo, 0x02,
        "127.0.0.1 must be blocked by provider Public-Only"
    );
    let (rep_10, _) = socks5_raw_connect_ipv4(tunnel.socks5_addr(), [10, 0, 0, 1], 80).await;
    assert_eq!(
        rep_10, 0x02,
        "10.0.0.1 must be blocked by provider Public-Only"
    );
    let (rep_192, _) = socks5_raw_connect_ipv4(tunnel.socks5_addr(), [192, 168, 1, 1], 80).await;
    assert_eq!(
        rep_192, 0x02,
        "192.168.1.1 must be blocked by provider Public-Only"
    );
    let (rep_lh, _) =
        socks5_raw_connect_domain(tunnel.socks5_addr(), "localhost", target_http.port()).await;
    assert_eq!(
        rep_lh, 0x02,
        "localhost must be blocked by provider Public-Only"
    );
    assert_eq!(
        provider_hits.load(Ordering::SeqCst),
        0,
        "Provider dialer must NEVER be called for private/loopback destinations"
    );

    tunnel.shutdown().await;
    prov_cancel.cancel();
    let _ = prov_task.await;

    // --- Part B: Enterprise high-isolation / dedicated computer anti-proliferation ---
    let (ent_addr, ent_state, ent_ctrl) = spawn_server(pool.clone(), true).await;
    let ent_base = format!("http://{ent_addr}");
    let ent_caps = common::ENTERPRISE_CAPS_HEADER;

    // Enable enterprise host machine browser egress policy
    let pol_res = http
        .patch(format!(
            "{ent_base}/api/internal/execution-environments/host-machine-policy"
        ))
        .bearer_auth(&ent_ctrl)
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(pol_res.status(), 200);

    // Seed a dedicated high-isolation enterprise computer (`role = Dedicated, isolation_rank = 2`)
    let dedicated_comp_id = new_uuid_v7();
    let now = Utc::now();
    ComputersRepo::new(pool.clone())
        .insert(&Computer {
            id: dedicated_comp_id,
            owner_user_id: owner_id.clone(),
            enterprise_id: Some("ent-cross-spec-i3".into()),
            name: "Enterprise High-Isolation Dedicated".into(),
            role: ComputerRole::Dedicated,
            lifecycle_state: ComputerLifecycleState::Ready,
            isolation_rank: 2,
            base_url: "http://127.0.0.1:18790".into(),
            control_token_enc: None,
            control_epoch: 1,
            capabilities: json!({}),
            browser_profile_mode: "isolated".into(),
            image_ref: None,
            last_heartbeat_at: Some(now),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Enroll + grant an employee host machine `ent_m` and connect real provider engine
    let ent_m = Uuid::now_v7();
    let ent_enroll = MachineEnrollmentClient::new(&ent_base)
        .unwrap()
        .with_client_capabilities(ent_caps);
    let ent_creds = ent_enroll
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: ent_m,
                label: "Employee Laptop".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let ent_conn_id = ent_enroll.connect().await.unwrap();
    let ent_grant = http
        .post(format!("{ent_base}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .header("x-botseat-client-capabilities", ent_caps)
        .json(&json!({
            "machineId": ent_m,
            "scopeType": "bot",
            "scopeId": format!("ent-bot-{owner_id}"),
            "allowedCapabilities": ["browser_egress"],
            "allowBrowserEgress": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ent_grant.status(), 200);

    let ent_dep_id = ent_enroll.fetch_browser_network_identity().await.unwrap();
    let ent_provider_hits = Arc::new(AtomicUsize::new(0));
    let ent_provider = Arc::new(BrowserNetworkProviderEngine::with_network(
        BrowserNetworkProviderConfig {
            server_url: ent_base.clone(),
            machine_id: ent_m,
            credential: ent_creds.credential.clone(),
            connection_id: ent_conn_id,
            deployment_id: ent_dep_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
        Arc::new(StaticPublicDns("93.184.216.34".parse().unwrap())),
        Arc::new(CountingLoopbackDialer {
            target: target_http,
            hits: Arc::clone(&ent_provider_hits),
        }),
    ));
    let ent_prov_cancel = CancellationToken::new();
    let epc = ent_prov_cancel.clone();
    let ep_eng = Arc::clone(&ent_provider);
    let ent_prov_task = tokio::spawn(async move {
        let _ = ep_eng.run_session(None, epc).await;
    });
    for _ in 0..40 {
        if ent_state
            .host_bridge
            .browser_network
            .has_provider(ent_m)
            .await
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        ent_state
            .host_bridge
            .browser_network
            .has_provider(ent_m)
            .await
    );

    // Connect real BrowserTunnelClient carrying `dedicated_comp_id`!
    let direct_hits = Arc::new(AtomicUsize::new(0));
    let mut ent_tunnel_cfg = BrowserTunnelConfig::new(
        format!("ws://{ent_addr}/api/internal/browser-network/ws"),
        ent_ctrl,
    );
    ent_tunnel_cfg.computer_id = Some(dedicated_comp_id);
    ent_tunnel_cfg.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));

    let ent_tunnel = spawn_browser_tunnel_with_dialer(
        ent_tunnel_cfg,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        Arc::new(CountingDirectEgressDialer {
            target: target_http,
            hits: Arc::clone(&direct_hits),
        }),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    // Server MUST force `RouteDecision::Server` (NEVER employee host `ent_m`)!
    let ent_route = ent_tunnel
        .wait_for_route(Duration::from_secs(5), |r| {
            !matches!(r, RouteDecision::Unavailable { .. })
        })
        .await
        .unwrap();
    assert!(
        matches!(ent_route, RouteDecision::Server { .. }),
        "Enterprise dedicated high-isolation computer MUST be forced to server-only route, got {ent_route:?}"
    );

    // Public HTTP request succeeds via server direct egress with ZERO hits on employee host machine!
    let ent_socks_http = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://{}", ent_tunnel.socks5_addr())).unwrap())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let body = ent_socks_http
        .get("http://example.com/hello")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "cross-spec-i3-http-ok");
    assert_eq!(
        ent_provider_hits.load(Ordering::SeqCst),
        0,
        "Dedicated high-isolation computer must NEVER traverse employee host egress"
    );
    assert_eq!(direct_hits.load(Ordering::SeqCst), 1);

    // Private IP is STILL blocked even in server direct mode
    let (rep_ent_priv, _) =
        socks5_raw_connect_ipv4(ent_tunnel.socks5_addr(), [127, 0, 0, 1], target_http.port()).await;
    assert_eq!(rep_ent_priv, 0x02);

    ent_tunnel.shutdown().await;
    ent_prov_cancel.cancel();
    let _ = ent_prov_task.await;
}

#[tokio::test]
async fn cross_spec_i3_multi_computer_concurrent_streams_zero_cross_talk_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_owner_id, bearer) = seed_user_and_token(&pool, "i3multi").await;
    let (server_addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{server_addr}");

    let target_http = spawn_target_http_server().await;
    let provider_hits = Arc::new(AtomicUsize::new(0));

    // Single shared host provider M1
    let m1 = Uuid::now_v7();
    let enroll = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = enroll
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Shared Host Exit".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = enroll.connect().await.unwrap();
    let dep_id = enroll.fetch_browser_network_identity().await.unwrap();

    let provider = Arc::new(BrowserNetworkProviderEngine::with_network(
        BrowserNetworkProviderConfig {
            server_url: base_url.clone(),
            machine_id: m1,
            credential: creds.credential.clone(),
            connection_id: conn_id,
            deployment_id: dep_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
        Arc::new(StaticPublicDns("93.184.216.34".parse().unwrap())),
        Arc::new(CountingLoopbackDialer {
            target: target_http,
            hits: Arc::clone(&provider_hits),
        }),
    ));
    let prov_cancel = CancellationToken::new();
    let pc = prov_cancel.clone();
    let pe = Arc::clone(&provider);
    let prov_task = tokio::spawn(async move {
        let _ = pe.run_session(None, pc).await;
    });
    for _ in 0..40 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Boot TWO independent real BrowserTunnelClients (`comp_a` and `comp_b`)
    let comp_a_id = Uuid::now_v7();
    let comp_b_id = Uuid::now_v7();

    let mut cfg_a = BrowserTunnelConfig::new(
        format!("ws://{server_addr}/api/internal/browser-network/channel"),
        control_tok.clone(),
    );
    cfg_a.computer_id = Some(comp_a_id);
    cfg_a.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let tunnel_a = spawn_browser_tunnel(
        cfg_a,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let mut cfg_b = BrowserTunnelConfig::new(
        format!("ws://{server_addr}/api/internal/browser-network/ws"),
        control_tok,
    );
    cfg_b.computer_id = Some(comp_b_id);
    cfg_b.socks5_bind_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let tunnel_b = spawn_browser_tunnel(
        cfg_b,
        Arc::new(Mutex::new(BrowserNetworkState::default())),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    tunnel_a
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { machine_id, .. } if machine_id == &m1.to_string())
        })
        .await
        .unwrap();
    tunnel_b
        .wait_for_route(Duration::from_secs(5), |r| {
            matches!(r, RouteDecision::Machine { machine_id, .. } if machine_id == &m1.to_string())
        })
        .await
        .unwrap();

    // Launch 24 concurrent HTTP POST streams (12 per computer, including >160 KiB payloads)
    // through the SINGLE shared host provider M1 and verify 100% attribution & ZERO cross-talk!
    let client_a = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://{}", tunnel_a.socks5_addr())).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let client_b = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://{}", tunnel_b.socks5_addr())).unwrap())
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();

    let mut tasks = Vec::new();
    for i in 0..12usize {
        for (label, cli) in [("compA", client_a.clone()), ("compB", client_b.clone())] {
            let tag = format!("{label}-req-{i:02}");
            let payload_len = if i % 4 == 0 { 164 * 1024 } else { 8 * 1024 };
            let seed = (if label == "compA" { 17u8 } else { 73u8 }).wrapping_add(i as u8);
            let mut body = vec![0u8; payload_len];
            for (idx, b) in body.iter_mut().enumerate() {
                *b = seed.wrapping_add((idx % 239) as u8);
            }
            let prefix = format!("{tag}::");
            body[..prefix.len()].copy_from_slice(prefix.as_bytes());

            tasks.push(tokio::spawn(async move {
                let resp = cli
                    .post("http://example.com/echo")
                    .header("x-client-tag", &tag)
                    .body(body.clone())
                    .send()
                    .await
                    .unwrap_or_else(|e| panic!("Request {tag} failed: {e}"));
                assert_eq!(resp.status(), 200, "HTTP status for {tag}");
                let echo_tag = resp
                    .headers()
                    .get("x-echo-tag")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                assert_eq!(echo_tag, tag, "Cross-talk detected on header tag!");
                let bytes = resp.bytes().await.unwrap();
                assert_eq!(bytes.len(), body.len(), "Length mismatch on {tag}");
                assert_eq!(
                    bytes.as_ref(),
                    body.as_slice(),
                    "Payload cross-talk detected on {tag}!"
                );
            }));
        }
    }

    for t in tasks {
        t.await.unwrap();
    }

    assert!(
        provider_hits.load(Ordering::SeqCst) >= 2,
        "Requests must traverse real shared host provider M1"
    );

    tunnel_a.shutdown().await;
    tunnel_b.shutdown().await;
    prov_cancel.cancel();
    let _ = prov_task.await;
}
