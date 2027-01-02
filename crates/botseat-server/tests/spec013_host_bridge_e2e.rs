//! Ephemeral PG17 end-to-end integration tests for Spec 013 (`FP-090`..`FP-092`, `FP-095`, `FP-098`):
//! 1. Host enrollment with same-hardware-fingerprint transactional deduplication (migrating
//!    `host_machine_grants` & `system_settings(namespace='browser_network')`), disabled-machine 403,
//!    secret-free listing, and `cleanup(offline|duplicates)` preserving online & distinct-fp machines.
//! 2. Pure outbound `MachineRelay` 1-RTT optimization (normal completion does NOT wake idle poll),
//!    cancellation wakeup (`cancelled`), single-claim body/response 409, and disconnect 409 non-replay.
//! 3. `HostMachineGrant` scope/capability enforcement, high-isolation/dedicated enterprise computer
//!    anti-proliferation guard, `approval_requests(kind='host_action')`, and cascading revocation across
//!    single-grant delete, disable, sign-out, freeze-employee, and policy-off.
//! 4. Real `botseat-browser-network.v1` 12-byte binary mux WS bidirectional tunnel using real
//!    `BrowserNetworkProviderEngine` + `BrowserNetworkService` + computer WS peer + real TCP echo
//!    server, Public-Only `destination_blocked`, optimistic revision 409, `/retry`, epoch fencing,
//!    immediate failover, and 30s anti-flap failback.
//! 5. Local screen control (`FP-090`) enterprise `403 screen_space_unsupported` total lock-out,
//!    personal smart machine selection (`preferred` non-drift + `409 screen_machine_ambiguous`),
//!    real `botseat-screen-stream-v1` WS publish/subscribe, CSWSH cross-origin 403, latest-1-frame
//!    memory read, and instant cache wipe on revocation.
//! 6. `FP-098` `ListMachines` (`/api/internal/machines/observe`), real `HostShellJobManager` process
//!    tree termination on grant revocation, `256 MiB` limit (`413 file_transfer_too_large` for
//!    `256 MiB + 1 B`), `allow_host_shell`/`allow_file_transfer` 403 gates, and streaming file
//!    upload/download with SHA-256 verification and zero leftover staging files.

mod common;

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_computer::tools::host_transfer::HostBridgeInternalClient;
use botseat_core::CoreError;
use botseat_core::enums::{
    ComputerLifecycleState, ComputerRole, HostDeviceKind, PasswordAlgo, ServerKind, SpaceType,
};
use botseat_core::host_bridge::{
    ControlMessage, DEFAULT_STREAM_WINDOW, FileTransferDirection, FileTransferInitRequest,
    HostPlatform, HostShellJobRequest, HostShellJobStatus, MAX_HOST_FILE_TRANSFER_BYTES, MuxFrame,
    MuxFrameType, NETWORK_PROTOCOL, OpenTarget, SCREEN_STREAM_PROTOCOL, ScreenStreamMessage,
    TOTAL_TILES, derive_hardware_fingerprint,
};
use botseat_core::models::{Computer, User};
use botseat_core::new_uuid_v7;
use botseat_db::{ComputersRepo, HostMachineGrantsRepo, IdentityRepo, run_migrations};
use botseat_host_bridge::browser_network::{
    BrowserNetworkProviderConfig, BrowserNetworkProviderEngine, DnsResolver, NetworkConsentStore,
    TcpDialer,
};
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_host_bridge::{
    HostBridgeDispatcher, HostBridgeWorker, HostShellJobManager, MachineEnrollmentClient,
};
use botseat_server::auth::session::issue_local_session;
use botseat_server::host_bridge::grants::HostMachineGrantService;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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
        cfg.space_env.enterprise_id = Some("ent-spec013".into());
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

#[tokio::test]
async fn fp091_enrollment_dedup_cleanup_and_outbound_relay_1rtt_pg17() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "Run via `bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e`"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_user_and_token(&pool, "fp091owner").await;
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    // 1. Enroll original machine M1 with hardware fingerprint FP1
    let fp1 = derive_hardware_fingerprint(HostPlatform::Macos, "HW-MAC-001").unwrap();
    let m1 = Uuid::now_v7();
    let client1 = MachineEnrollmentClient::new(&base_url).unwrap();
    let c1 = client1
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "MacBook Pro (Old)".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: Some(fp1.clone()),
            },
        )
        .await
        .unwrap();
    assert_eq!(c1.machine_id, m1);

    // Attach a grant AND put M1 in browser_network sourceOrder
    let g_resp = http
        .post(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": m1,
            "scopeType": "bot",
            "scopeId": "bot-alpha",
            "allowedCapabilities": ["host_shell", "browser_egress"],
            "allowBrowserEgress": true,
            "allowHostShell": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(g_resp.status(), 200);

    let bn_patch = http
        .patch(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer)
        .json(&json!({ "sourceOrder": [m1.to_string(), "server"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(bn_patch.status(), 200);

    // 2. Re-enroll SAME physical machine (same FP1) under new UUID M2 -> MUST deduplicate atomically,
    //    migrate `host_machine_grants` AND `browser_network.sourceOrder`, and delete M1!
    let m2 = Uuid::now_v7();
    let client2 = MachineEnrollmentClient::new(&base_url).unwrap();
    let _c2 = client2
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m2,
                label: "MacBook Pro (Fresh)".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: Some(fp1.clone()),
            },
        )
        .await
        .unwrap();

    // Verify GET /api/v0/machines has ONLY M2 and leaks ZERO secrets/fingerprints/sessions
    let list_val: Value = http
        .get(format!("{base_url}/api/v0/machines"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list_str = serde_json::to_string(&list_val).unwrap();
    assert!(!list_str.contains("credentialHash"));
    assert!(!list_str.contains("hardwareFingerprint"));
    assert!(!list_str.contains("authSessionId"));
    assert_eq!(list_val["machines"].as_array().unwrap().len(), 1);
    assert_eq!(list_val["machines"][0]["machineId"], m2.to_string());

    // Verify grant migrated to M2's PK and browser_network sourceOrder migrated from M1 -> M2
    let grants_val: Value = http
        .get(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(grants_val["grants"].as_array().unwrap().len(), 1);

    let bn_get: Value = http
        .get(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bn_get["sourceOrder"], json!([m2.to_string(), "server"]));

    // 3. Test cleanup(duplicates) & cleanup(offline):
    //    Connect M2 online, add an offline isolated duplicate with same label AND another real-FP machine M3
    let _conn2 = client2.connect().await.unwrap();
    let m_iso = Uuid::now_v7();
    let _ = MachineEnrollmentClient::new(&base_url)
        .unwrap()
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m_iso,
                label: "MacBook Pro (Fresh)".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None, // isolated/no-fingerprint legacy row
            },
        )
        .await
        .unwrap();
    let fp3 = derive_hardware_fingerprint(HostPlatform::Linux, "HW-LINUX-999").unwrap();
    let m3 = Uuid::now_v7();
    let _ = MachineEnrollmentClient::new(&base_url)
        .unwrap()
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m3,
                label: "MacBook Pro (Fresh)".into(), // same label, DISTINCT real fingerprint!
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: Some(fp3),
            },
        )
        .await
        .unwrap();

    // `cleanup(duplicates)` MUST delete `m_iso`, keep online `m2`, and NEVER delete distinct-FP `m3`!
    let dup_clean: Value = http
        .post(format!("{base_url}/api/v0/machines/cleanup"))
        .bearer_auth(&bearer)
        .json(&json!({ "mode": "duplicates" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dup_clean["removedCount"], 1);
    assert_eq!(dup_clean["removedMachineIds"], json!([m_iso.to_string()]));

    // `cleanup(offline)` MUST delete offline `m3` and NEVER touch online `m2`!
    let off_clean: Value = http
        .post(format!("{base_url}/api/v0/machines/cleanup"))
        .bearer_auth(&bearer)
        .json(&json!({ "mode": "offline" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(off_clean["removedCount"], 1);
    assert_eq!(off_clean["removedMachineIds"], json!([m3.to_string()]));

    // 4. Outbound MachineRelay 1-RTT regression:
    //    Send request -> host claims body once (second claim = 409!) -> starts next idle poll ->
    //    submits response -> verify idle poll was NOT woken by normal completion!
    let http_c = http.clone();
    let base_c = base_url.clone();
    let ct_c = control_tok.clone();
    let fwd_task = tokio::spawn(async move {
        http_c
            .post(format!(
                "{base_c}/api/internal/machines/{m2}/bridge/v1/capabilities"
            ))
            .bearer_auth(&ct_c)
            .json(&json!({
                "tool": "PingTest",
                "botId": "bot-1",
                "callId": "call-1",
                "arguments": { "echo": "hello-relay" }
            }))
            .send()
            .await
            .unwrap()
    });

    let batch = client2.poll("MacBook Pro (Fresh)", None).await.unwrap();
    assert_eq!(batch.requests.len(), 1);
    let req_desc = &batch.requests[0];
    assert!(req_desc.has_body);

    let body1 = client2.claim_request_body(req_desc.id).await.unwrap();
    assert!(String::from_utf8_lossy(&body1).contains("hello-relay"));
    // Duplicate body claim MUST fail (single-delivery)!
    assert!(client2.claim_request_body(req_desc.id).await.is_err());

    // Park a 450ms long-poll BEFORE submitting normal response
    let creds2 = client2.credentials().await.unwrap();
    let conn2_id = creds2.connection_id.unwrap();
    let poll_start = Instant::now();
    let poll_task = {
        let http = http.clone();
        let base_url = base_url.clone();
        let cred = creds2.credential.clone();
        tokio::spawn(async move {
            let resp = http
                .post(format!("{base_url}/api/v0/machines/channel/poll"))
                .bearer_auth(&cred)
                .header("x-botseat-machine-id", m2.to_string())
                .header("x-botseat-connection-id", conn2_id.to_string())
                .json(&json!({ "active": [], "label": "MacBook Pro (Fresh)", "timeoutMs": 450 }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 200);
            poll_start.elapsed()
        })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Submit successful response -> MUST NOT wake the parked idle poll!
    client2
        .submit_response(
            req_desc.id,
            200,
            "application/json",
            bytes::Bytes::from_static(br#"{"pong":true}"#),
        )
        .await
        .unwrap();

    let caller_resp = fwd_task.await.unwrap();
    assert_eq!(caller_resp.status(), 200);
    assert_eq!(
        caller_resp.json::<Value>().await.unwrap(),
        json!({ "pong": true })
    );

    let elapsed = poll_task.await.unwrap();
    assert!(
        elapsed >= Duration::from_millis(380),
        "1-RTT optimization violated: normal response woke idle long-poll early ({elapsed:?})"
    );

    // 5. Disable machine -> re-enrolling SAME disabled fingerprint returns `403 machine_disabled`!
    let dis = http
        .patch(format!("{base_url}/api/v0/machines/{m2}"))
        .bearer_auth(&bearer)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(dis.status(), 200);
    assert!(!state.host_bridge.relay.is_online(m2).await);

    let re_enroll_disabled = http
        .post(format!("{base_url}/api/v0/machines/enroll"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": Uuid::now_v7(),
            "label": "Sneaky Re-enroll",
            "deviceKind": "desktop",
            "hardwareFingerprint": fp1
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(re_enroll_disabled.status(), 403);
    let _ = owner_id;
}

/// Mock DNS returning a public IP, paired with a loopback dialer redirecting that public IP
/// to our local TCP echo server — letting us test the FULL Public-Only policy AND real TCP
/// forwarding through `BrowserNetworkProviderEngine` + `BrowserNetworkService`!
struct TestPublicDns(IpAddr);

#[async_trait]
impl DnsResolver for TestPublicDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, CoreError> {
        Ok(vec![self.0])
    }
}

struct LoopbackRedirectDialer(SocketAddr);

#[async_trait]
impl TcpDialer for LoopbackRedirectDialer {
    async fn connect(&self, _addr: SocketAddr) -> Result<TcpStream, CoreError> {
        TcpStream::connect(self.0)
            .await
            .map_err(|e| CoreError::unavailable("connect_failed", e.to_string()))
    }
}

#[tokio::test]
async fn fp092_real_browser_network_v1_12byte_ws_tunnel_fencing_and_retry_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_owner_id, bearer) = seed_user_and_token(&pool, "bnowner").await;
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    // Start a real TCP echo server as the simulated public internet destination
    let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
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

    // Enroll + connect host machine M1
    let m1 = Uuid::now_v7();
    let enroll_client = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = enroll_client
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Mac Mini Egress".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = enroll_client.connect().await.unwrap();
    let dep_id = enroll_client
        .fetch_browser_network_identity()
        .await
        .unwrap();

    // Consent store MUST block before user consents, then allow after consent
    let tmp = tempfile::tempdir().unwrap();
    let consent = NetworkConsentStore::open(tmp.path().join("consent.json")).unwrap();
    let engine = Arc::new(BrowserNetworkProviderEngine::with_network(
        BrowserNetworkProviderConfig {
            server_url: base_url.clone(),
            machine_id: m1,
            credential: creds.credential.clone(),
            connection_id: conn_id,
            deployment_id: dep_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
        Arc::new(TestPublicDns("93.184.216.34".parse().unwrap())),
        Arc::new(LoopbackRedirectDialer(echo_addr)),
    ));
    assert!(engine.assert_local_consent(&consent).is_err());
    consent.set_consent(&base_url, dep_id, true).unwrap();
    assert!(engine.assert_local_consent(&consent).is_ok());

    // Launch real `BrowserNetworkProviderEngine` WS session
    let provider_cancel = CancellationToken::new();
    let eng_c = Arc::clone(&engine);
    let p_cancel_c = provider_cancel.clone();
    let provider_task = tokio::spawn(async move {
        let _ = eng_c.run_session(None, p_cancel_c).await;
    });

    // Connect simulated `botseat-computer` internal WS peer to `/api/internal/browser-network/channel`
    let mut comp_req = format!("ws://{addr}/api/internal/browser-network/channel")
        .into_client_request()
        .unwrap();
    comp_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {control_tok}").parse().unwrap(),
    );
    comp_req
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", NETWORK_PROTOCOL.parse().unwrap());
    comp_req.headers_mut().remove("Origin");
    let (mut comp_ws, _) = tokio_tungstenite::connect_async(comp_req).await.unwrap();

    // Wait for provider lease to register M1 into sourceOrder and activate device route!
    let mut active_epoch = None;
    for _ in 0..20 {
        let bn: Value = http
            .get(format!("{base_url}/api/v0/server-settings/browser-network"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if bn["runtime"]["activeMachineId"] == m1.to_string() {
            active_epoch = bn["runtime"]["routeEpoch"].as_str().map(str::to_owned);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let epoch = active_epoch.expect("Provider lease must activate M1 routeEpoch");

    // 1. Open stream #1 to public hostname -> REAL 12-byte binary mux echo round-trip!
    let open_ok = MuxFrame::open(
        1,
        &OpenTarget {
            host: "example.com".into(),
            port: 80,
            epoch: epoch.clone(),
        },
    )
    .unwrap();
    comp_ws
        .send(TungMsg::Binary(open_ok.encode().unwrap().into()))
        .await
        .unwrap();

    // Expect `Ready(1)` (skipping any initial Control Route/Invalidate frames)
    let mut got_ready = false;
    for _ in 0..10 {
        let msg = tokio::time::timeout(Duration::from_secs(3), comp_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            if f.frame_type == MuxFrameType::Ready && f.stream_id == 1 {
                got_ready = true;
                break;
            }
        }
    }
    assert!(got_ready, "Expected Ready(1) from real provider engine");

    // Send Data(1) and expect echoed bytes back!
    let payload = b"botseat-browser-network-v1-live-echo".to_vec();
    comp_ws
        .send(TungMsg::Binary(
            MuxFrame::data(1, payload.clone())
                .unwrap()
                .encode()
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();

    let mut echoed = Vec::new();
    for _ in 0..10 {
        let msg = tokio::time::timeout(Duration::from_secs(3), comp_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            if f.frame_type == MuxFrameType::Data && f.stream_id == 1 {
                echoed.extend_from_slice(&f.payload);
                if echoed.len() >= payload.len() {
                    break;
                }
            }
        }
    }
    assert_eq!(echoed, payload);

    // 2. Open stream #2 to PRIVATE target `127.0.0.1` -> provider MUST reject with `destination_blocked`!
    let open_priv = MuxFrame::open(
        2,
        &OpenTarget {
            host: "127.0.0.1".into(),
            port: 80,
            epoch: epoch.clone(),
        },
    )
    .unwrap();
    comp_ws
        .send(TungMsg::Binary(open_priv.encode().unwrap().into()))
        .await
        .unwrap();
    let mut blocked_code = None;
    for _ in 0..10 {
        let msg = tokio::time::timeout(Duration::from_secs(3), comp_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            if f.frame_type == MuxFrameType::Error && f.stream_id == 2 {
                blocked_code = Some(f.parse_error().unwrap().code);
                break;
            }
        }
    }
    assert_eq!(blocked_code.as_deref(), Some("destination_blocked"));

    // 3. Optimistic revision conflict (409) + `/api/server-settings/browser-network/retry` epoch fence!
    let stale_patch = http
        .patch(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer)
        .json(&json!({
            "expectedRevision": 9999,
            "sourceOrder": ["server", m1.to_string()]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stale_patch.status(), 409);

    let retry_resp: Value = http
        .post(format!(
            "{base_url}/api/server-settings/browser-network/retry"
        ))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let new_epoch = retry_resp["runtime"]["routeEpoch"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(
        new_epoch, epoch,
        "retry MUST generate a fresh fenced routeEpoch"
    );

    // Attempting Open with stale old `epoch` MUST be rejected with `network_epoch_stale`!
    let stale_open = MuxFrame::open(
        3,
        &OpenTarget {
            host: "example.com".into(),
            port: 80,
            epoch: epoch.clone(),
        },
    )
    .unwrap();
    comp_ws
        .send(TungMsg::Binary(stale_open.encode().unwrap().into()))
        .await
        .unwrap();
    let mut stale_code = None;
    for _ in 0..15 {
        let msg = tokio::time::timeout(Duration::from_secs(3), comp_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            if f.frame_type == MuxFrameType::Error && f.stream_id == 3 {
                stale_code = Some(f.parse_error().unwrap().code);
                break;
            }
        }
    }
    assert_eq!(stale_code.as_deref(), Some("network_epoch_stale"));

    // 4. Disconnect M1 -> immediate failover to `server`; reconnect -> stays `server` until 30s stability!
    provider_cancel.cancel();
    let _ = provider_task.await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let after_dc: Value = http
        .get(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_dc["runtime"]["state"], "server");

    // Reconnect M1 -> freshly online (< 30s), reconcile(prefer_first=false) MUST stay on `server`!
    let p2_cancel = CancellationToken::new();
    let eng2 = Arc::clone(&engine);
    let p2_c = p2_cancel.clone();
    let p2_task = tokio::spawn(async move {
        let _ = eng2.run_session(None, p2_c).await;
    });
    for _ in 0..20 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let rt_early = state
        .host_bridge
        .browser_network
        .reconcile(&pool, false, false)
        .await
        .unwrap();
    assert_eq!(
        rt_early.state, "server",
        "Must NOT fail back before 30s continuous health"
    );

    // Backdate M1 online_since to 31s ago -> failback activates M1!
    state
        .host_bridge
        .browser_network
        .backdate_provider_online_since_for_test(m1, Duration::from_secs(31))
        .await;
    let rt_failback = state
        .host_bridge
        .browser_network
        .reconcile(&pool, false, false)
        .await
        .unwrap();
    assert_eq!(
        rt_failback.active_machine_id.as_deref(),
        Some(m1.to_string().as_str())
    );

    p2_cancel.cancel();
    let _ = p2_task.await;
    let _ = comp_ws.close(None).await;
}

#[tokio::test]
async fn fp090_screen_enterprise_403_personal_routing_stream_and_cswsh_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_user_and_token(&pool, "scrowner").await;

    // --- Part A: Enterprise server MUST reject ALL HostScreen surfaces with `403 screen_space_unsupported` ---
    let (ent_addr, _ent_state, ent_ctrl) = spawn_server(pool.clone(), true).await;
    let http = reqwest::Client::new();
    let ent_sel = http
        .get(format!("http://{ent_addr}/api/internal/machines/screen"))
        .bearer_auth(&ent_ctrl)
        .send()
        .await
        .unwrap();
    assert_eq!(ent_sel.status(), 403);
    assert_eq!(
        ent_sel.json::<Value>().await.unwrap()["error"]["code"],
        "screen_space_unsupported"
    );

    let ent_cap = http
        .post(format!(
            "http://{ent_addr}/api/internal/machines/{}/bridge/v1/capabilities",
            Uuid::now_v7()
        ))
        .bearer_auth(&ent_ctrl)
        .json(&json!({ "tool": "HostScreen", "botId": "b1", "callId": "c1", "arguments": {} }))
        .send()
        .await
        .unwrap();
    assert_eq!(ent_cap.status(), 403);
    assert_eq!(
        ent_cap.json::<Value>().await.unwrap()["error"]["code"],
        "screen_space_unsupported"
    );

    // Enterprise high-isolation / dedicated computer anti-proliferation guard (`can_use_as_browser_egress`)
    let hm_repo = HostMachineGrantsRepo::new(pool.clone());
    let ent_m = hm_repo
        .upsert_host_machine(&botseat_core::models::HostMachine {
            id: new_uuid_v7(),
            owner_user_id: owner_id.clone(),
            machine_id: new_uuid_v7(),
            device_kind: HostDeviceKind::Desktop,
            hardware_fingerprint_hash: "fp-ent-1".into(),
            display_name: "Employee Laptop".into(),
            transport: "relay".into(),
            bridge_url: None,
            credential_hash: "cred-ent-1".into(),
            auth_session_id: None,
            enabled: true,
            capabilities: json!({}),
            last_seen_at: Some(Utc::now()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();
    let now = Utc::now();
    hm_repo
        .insert_grant(&botseat_core::models::HostMachineGrant {
            id: new_uuid_v7(),
            machine_id: ent_m.id,
            owner_user_id: owner_id.clone(),
            scope_type: "bot".into(),
            scope_id: "b1".into(),
            allowed_capabilities: vec!["browser_egress".into()],
            allow_browser_egress: true,
            allow_host_shell: false,
            allow_file_transfer: false,
            expires_at: None,
            revoked_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let high_iso_comp = Computer {
        id: new_uuid_v7(),
        owner_user_id: owner_id.clone(),
        enterprise_id: Some("ent-spec013".into()),
        name: "Dedicated High-Iso".into(),
        role: ComputerRole::Dedicated,
        lifecycle_state: ComputerLifecycleState::Ready,
        isolation_rank: 2,
        base_url: "http://127.0.0.1:8790".into(),
        control_token_enc: None,
        control_epoch: 1,
        capabilities: json!({}),
        browser_profile_mode: "isolated".into(),
        image_ref: None,
        last_heartbeat_at: Some(now),
        created_at: now,
        updated_at: now,
    };
    ComputersRepo::new(pool.clone())
        .insert(&high_iso_comp)
        .await
        .unwrap();
    assert!(
        !HostMachineGrantService::can_use_as_browser_egress(
            &pool,
            true,
            &ent_m,
            Some(&high_iso_comp)
        )
        .await
        .unwrap(),
        "High-isolation / dedicated enterprise computer MUST NEVER use employee host egress"
    );

    // --- Part B: Personal space screen selection + real `botseat-screen-stream-v1` WS + CSWSH block ---
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");

    let m1 = Uuid::now_v7();
    let c1 = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds1 = c1
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Desktop A".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn1 = c1.connect().await.unwrap();
    c1.heartbeat(
        "Desktop A",
        Some(&botseat_core::host_bridge::HostScreenCapability {
            supported: None,
            enabled: true,
            permissions: botseat_core::host_bridge::HostScreenPermissions {
                screen_recording: true,
                accessibility: true,
            },
            routes_ready: None,
        }),
    )
    .await
    .unwrap();

    // Unique online ready desktop -> selected automatically!
    let sel_one: Value = http
        .get(format!(
            "{base_url}/api/internal/machines/screen?ownerUserId={owner_id}"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sel_one["machineId"], m1.to_string());

    // Add second online desktop M2 -> without preference MUST return `409 screen_machine_ambiguous`!
    let m2 = Uuid::now_v7();
    let c2 = MachineEnrollmentClient::new(&base_url).unwrap();
    let _ = c2
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m2,
                label: "Desktop B".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _ = c2.connect().await.unwrap();
    c2.heartbeat(
        "Desktop B",
        Some(&botseat_core::host_bridge::HostScreenCapability {
            supported: None,
            enabled: true,
            permissions: botseat_core::host_bridge::HostScreenPermissions {
                screen_recording: true,
                accessibility: true,
            },
            routes_ready: None,
        }),
    )
    .await
    .unwrap();
    let amb = http
        .get(format!(
            "{base_url}/api/internal/machines/screen?ownerUserId={owner_id}"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(amb.status(), 409);
    assert_eq!(
        amb.json::<Value>().await.unwrap()["error"]["code"],
        "screen_machine_ambiguous"
    );

    // CSWSH check: cross-site Origin MUST be rejected with 403!
    let mut bad_viewer = format!("ws://{addr}/api/v0/machines/{m1}/screen-stream")
        .into_client_request()
        .unwrap();
    bad_viewer
        .headers_mut()
        .insert("Authorization", format!("Bearer {bearer}").parse().unwrap());
    bad_viewer
        .headers_mut()
        .insert("Origin", "https://evil.attacker.example".parse().unwrap());
    bad_viewer.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        SCREEN_STREAM_PROTOCOL.parse().unwrap(),
    );
    assert!(tokio_tungstenite::connect_async(bad_viewer).await.is_err());

    // Valid publisher WS + valid viewer WS -> frame delivered + latest-1-frame in memory + wiped on revoke!
    let mut pub_req = format!("ws://{addr}/api/v0/machines/channel/screen-stream")
        .into_client_request()
        .unwrap();
    pub_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", creds1.credential).parse().unwrap(),
    );
    pub_req
        .headers_mut()
        .insert("x-botseat-machine-id", m1.to_string().parse().unwrap());
    pub_req.headers_mut().insert(
        "x-botseat-connection-id",
        conn1.to_string().parse().unwrap(),
    );
    pub_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        SCREEN_STREAM_PROTOCOL.parse().unwrap(),
    );
    pub_req.headers_mut().remove("Origin");
    let (mut pub_ws, _) = tokio_tungstenite::connect_async(pub_req).await.unwrap();

    let mut view_req = format!("ws://{addr}/api/v0/machines/{m1}/screen-stream")
        .into_client_request()
        .unwrap();
    view_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {bearer}").parse().unwrap());
    view_req
        .headers_mut()
        .insert("Origin", "tauri://localhost".parse().unwrap());
    view_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        SCREEN_STREAM_PROTOCOL.parse().unwrap(),
    );
    let (mut view_ws, _) = tokio_tungstenite::connect_async(view_req).await.unwrap();

    let frame_msg = ScreenStreamMessage::Frame {
        seq: 1,
        captured_at: Utc::now().to_rfc3339(),
        display: "main".into(),
        width: 1280,
        height: 720,
        displays: vec![],
        mime_type: "image/jpeg".into(),
        data: "ffd8ffe0".into(),
        byte_length: 8,
        changed_tiles: 12,
        total_tiles: TOTAL_TILES,
    };
    pub_ws
        .send(TungMsg::Text(
            serde_json::to_string(&frame_msg).unwrap().into(),
        ))
        .await
        .unwrap();

    let got = tokio::time::timeout(Duration::from_secs(2), view_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match got {
        TungMsg::Text(s) => assert!(s.contains("\"seq\":1")),
        other => panic!("Expected text screen frame, got {other:?}"),
    }

    // Internal latest-frame read hits RAM cache
    let latest_resp = http
        .get(format!(
            "{base_url}/api/internal/machines/{m1}/screen-frame"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(latest_resp.status(), 200);
    assert_eq!(latest_resp.json::<Value>().await.unwrap()["seq"], 1);

    // Revoke machine -> RAM cache immediately cleared (404) and streams closed!
    state
        .host_bridge
        .cascade_revoke_machine(m1, "revoked")
        .await;
    let after_rev = http
        .get(format!(
            "{base_url}/api/internal/machines/{m1}/screen-frame"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(after_rev.status(), 404);
}

#[tokio::test]
async fn fp098_host_shell_process_tree_revocation_256mib_transfer_and_grants_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_user_and_token(&pool, "fp098owner").await;
    let (addr, _state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    // Enroll + connect host machine M1
    let m1 = Uuid::now_v7();
    let host_client = MachineEnrollmentClient::new(&base_url).unwrap();
    let _creds = host_client
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Build Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _conn = host_client.connect().await.unwrap();

    // 1. Without grant (`allow_host_shell` / `allow_file_transfer`) -> BOTH rejected 403!
    let no_shell = http
        .post(format!("{base_url}/api/internal/machines/{m1}/host/jobs"))
        .bearer_auth(&control_tok)
        .json(&HostShellJobRequest {
            bot_id: "bot-98".into(),
            scope_type: "bot".into(),
            scope_id: "bot-98".into(),
            command: "echo hi".into(),
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(5000),
            sandbox_policy: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(no_shell.status(), 403);

    let no_xfer = http
        .post(format!(
            "{base_url}/api/internal/machines/{m1}/bridge/v1/file-transfer"
        ))
        .bearer_auth(&control_tok)
        .json(&json!({
            "direction": "copy_to_box",
            "hostPath": "/tmp/a.bin",
            "boxPath": "/workspace/a.bin",
            "byteSize": 100,
            "scopeType": "bot",
            "scopeId": "bot-98"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_xfer.status(), 403);

    // 2. Grant `allow_host_shell = true` & `allow_file_transfer = true` for bot-98
    let g_val: Value = http
        .post(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": m1,
            "scopeType": "bot",
            "scopeId": "bot-98",
            "allowedCapabilities": ["host_shell", "file_transfer"],
            "allowHostShell": true,
            "allowFileTransfer": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grant_id: Uuid = g_val["id"].as_str().unwrap().parse().unwrap();

    // Verify `ListMachines` (`GET /api/internal/machines/observe`) reports true flags and ZERO secrets
    let obs: Value = http
        .get(format!(
            "{base_url}/api/internal/machines/observe?ownerUserId={owner_id}&scopeType=bot&scopeId=bot-98"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(obs["machines"][0]["allowHostShell"], true);
    assert_eq!(obs["machines"][0]["allowFileTransfer"], true);

    // 3. `256 MiB + 1 B` rejected with `413 file_transfer_too_large`; exact `256 MiB` accepted at init!
    let over_limit = http
        .post(format!(
            "{base_url}/api/internal/machines/{m1}/bridge/v1/file-transfer"
        ))
        .bearer_auth(&control_tok)
        .json(&json!({
            "direction": "copy_to_box",
            "hostPath": "/tmp/huge.bin",
            "boxPath": "/workspace/huge.bin",
            "byteSize": MAX_HOST_FILE_TRANSFER_BYTES + 1,
            "scopeType": "bot",
            "scopeId": "bot-98"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(over_limit.status(), 413);
    assert_eq!(
        over_limit.json::<Value>().await.unwrap()["error"]["code"],
        "file_transfer_too_large"
    );

    // Exact 256 MiB boundary handshake succeeds
    let exact_limit = http
        .post(format!(
            "{base_url}/api/internal/machines/{m1}/bridge/v1/file-transfer"
        ))
        .bearer_auth(&control_tok)
        .json(&json!({
            "direction": "copy_to_box",
            "hostPath": "/tmp/exact256.bin",
            "boxPath": "/workspace/exact256.bin",
            "byteSize": MAX_HOST_FILE_TRANSFER_BYTES,
            "scopeType": "bot",
            "scopeId": "bot-98"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(exact_limit.status(), 200);

    // Real streaming upload + streaming download with SHA-256 verification
    let xfer_init: Value = http
        .post(format!(
            "{base_url}/api/internal/machines/{m1}/bridge/v1/file-transfer"
        ))
        .bearer_auth(&control_tok)
        .json(&json!({
            "direction": "copy_to_box",
            "hostPath": "/tmp/payload.bin",
            "boxPath": "/workspace/payload.bin",
            "byteSize": 65536,
            "scopeType": "bot",
            "scopeId": "bot-98"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = xfer_init["transferId"].as_str().unwrap();
    let data = vec![0x3Cu8; 65536];
    let up_val: Value = http
        .put(format!(
            "{base_url}/api/internal/machines/{m1}/bridge/v1/file-transfer/{tid}"
        ))
        .bearer_auth(&control_tok)
        .body(data.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(up_val["byteSize"], 65536);
    let expected_sha = up_val["sha256"].as_str().unwrap().to_owned();

    let dl_resp = http
        .get(format!(
            "{base_url}/api/internal/machines/{m1}/bridge/v1/file-transfer/{tid}"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(dl_resp.status(), 200);
    assert_eq!(
        dl_resp
            .headers()
            .get("x-botseat-sha256")
            .unwrap()
            .to_str()
            .unwrap(),
        expected_sha
    );
    assert_eq!(dl_resp.bytes().await.unwrap().as_ref(), data.as_slice());

    // 4. Real Host Shell job via outbound relay -> revoke grant mid-execution -> kills real OS process tree!
    let shell_mgr = Arc::new(HostShellJobManager::new(m1));
    let tmp = tempfile::tempdir().unwrap();
    let pid_file = tmp.path().join("e2e-shell-child.pid");
    let long_cmd = format!("sleep 30 & echo $! > '{}' ; wait", pid_file.display());

    // Background host poll worker bridging `/v1/shell` & `/v1/await-shell` to real `HostShellJobManager`
    let hc_worker = host_client.clone();
    let sm_worker = Arc::clone(&shell_mgr);
    let worker_task = tokio::spawn(async move {
        loop {
            match hc_worker.poll("Build Mac", None).await {
                Ok(batch) => {
                    for req in batch.requests {
                        if req.path == "/v1/shell" {
                            let body = hc_worker.claim_request_body(req.id).await.unwrap();
                            let v: Value = serde_json::from_slice(&body).unwrap();
                            let job_id: Uuid = v["jobId"].as_str().unwrap().parse().unwrap();
                            let job_req: HostShellJobRequest = serde_json::from_value(v).unwrap();
                            let view = sm_worker.spawn_job(job_id, &job_req).await.unwrap();
                            let _ = hc_worker
                                .submit_response(
                                    req.id,
                                    200,
                                    "application/json",
                                    bytes::Bytes::from(serde_json::to_vec(&view).unwrap()),
                                )
                                .await;
                        }
                    }
                }
                Err(_) => {
                    // Relay disconnected / revoked -> host IMMEDIATELY kills all running Shell process trees!
                    sm_worker.abort_all(true).await;
                    break;
                }
            }
        }
    });

    let started_job: Value = http
        .post(format!("{base_url}/api/internal/machines/{m1}/host/jobs"))
        .bearer_auth(&control_tok)
        .json(&HostShellJobRequest {
            bot_id: "bot-98".into(),
            scope_type: "bot".into(),
            scope_id: "bot-98".into(),
            command: long_cmd,
            cwd: None,
            env: BTreeMap::new(),
            timeout_ms: Some(30_000),
            sandbox_policy: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job_id: Uuid = started_job["jobId"].as_str().unwrap().parse().unwrap();

    // Wait for real background sleep child PID to appear
    let mut child_pid: Option<i32> = None;
    for _ in 0..50 {
        if let Ok(raw) = std::fs::read_to_string(&pid_file)
            && let Ok(p) = raw.trim().parse::<i32>()
        {
            child_pid = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let child_pid = child_pid.expect("Real child process PID must be spawned");

    // Revoke the `HostMachineGrant` while shell job is running!
    let rev = http
        .delete(format!("{base_url}/api/v0/host-machine-grants/{grant_id}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), 200);

    // Server immediately reports job as `revoked`!
    let job_after: Value = http
        .get(format!(
            "{base_url}/api/internal/machines/{m1}/host/jobs/{job_id}?waitMs=500"
        ))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(job_after["status"], "revoked");

    // Wait for host worker to exit on relay disconnect & confirm descendant PID is dead!
    let _ = tokio::time::timeout(Duration::from_secs(3), worker_task).await;
    assert_eq!(
        shell_mgr.await_job(job_id, 500).await.unwrap().status,
        HostShellJobStatus::Revoked
    );

    #[cfg(unix)]
    {
        let mut dead = false;
        for _ in 0..30 {
            let status = std::process::Command::new("kill")
                .args(["-0", &child_pid.to_string()])
                .status();
            if status.is_ok_and(|s| !s.success()) {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            dead,
            "Real OS child PID {child_pid} must be terminated on grant revocation"
        );
    }

    // 5. `approval_requests(kind = 'host_action')` create + approve lifecycle
    let appr: Value = http
        .post(format!("{base_url}/api/v0/host-action-approvals"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": m1,
            "scopeType": "bot",
            "scopeId": "bot-98",
            "capability": "host_shell",
            "targetSummary": "Run build script on Build Mac"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(appr["kind"], "host_action");
    assert_eq!(appr["status"], "pending");
    let appr_id = appr["id"].as_str().unwrap();

    let decided: Value = http
        .post(format!(
            "{base_url}/api/v0/host-action-approvals/{appr_id}/decide"
        ))
        .bearer_auth(&bearer)
        .json(&json!({ "decision": "approve", "comment": "Approved by owner" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(decided["status"], "approved");
    let _ = FileTransferDirection::CopyFromBox;
}

#[tokio::test]
async fn fp091_all_revocation_triggers_cascade_immediately_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer1) = seed_user_and_token(&pool, "revowner1").await;
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    // Helper: enroll & connect a machine on a given bearer token
    let enroll_and_connect = |tok: String, label: &'static str| {
        let base_url = base_url.clone();
        async move {
            let mid = Uuid::now_v7();
            let cli = MachineEnrollmentClient::new(&base_url).unwrap();
            let _ = cli
                .enroll(
                    &tok,
                    &EnrollRequestPayload {
                        machine_id: mid,
                        label: label.into(),
                        device_kind: HostDeviceKind::Desktop,
                        hardware_fingerprint: None,
                    },
                )
                .await
                .unwrap();
            let _ = cli.connect().await.unwrap();
            (mid, cli)
        }
    };

    // Trigger 1: Owner sign-out revokes bound session AND disconnects machine relay immediately!
    let (m_sess, cli_sess) = enroll_and_connect(bearer1.clone(), "Session Mac").await;
    assert!(state.host_bridge.relay.is_online(m_sess).await);
    let so = http
        .post(format!("{base_url}/api/v0/auth/sign-out"))
        .bearer_auth(&bearer1)
        .send()
        .await
        .unwrap();
    assert_eq!(so.status(), 200);
    assert!(!state.host_bridge.relay.is_online(m_sess).await);
    assert!(cli_sess.poll("Session Mac", None).await.is_err());

    // Issue fresh session for triggers 2..4
    let (_s2, bearer2) = issue_local_session(&pool, &owner_id).await.unwrap();

    // Sign-out is not a manual disable: the same machine re-enrolls with the new session,
    // while the credential minted under the revoked session stays dead.
    let cli_re = MachineEnrollmentClient::new(&base_url).unwrap();
    cli_re
        .enroll(
            &bearer2,
            &EnrollRequestPayload {
                machine_id: m_sess,
                label: "Session Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .expect("re-enroll after sign-out must succeed");
    cli_re.connect().await.unwrap();
    assert!(state.host_bridge.relay.is_online(m_sess).await);
    assert!(cli_sess.connect().await.is_err());
    cli_re.disconnect().await.unwrap();

    // Trigger 2: Employee freeze revokes all host machines & grants for that owner!
    let (m_emp, cli_emp) = enroll_and_connect(bearer2.clone(), "Employee Mac").await;
    assert!(state.host_bridge.relay.is_online(m_emp).await);
    let frz = http
        .post(format!(
            "{base_url}/api/internal/execution-environments/freeze-employee"
        ))
        .bearer_auth(&control_tok)
        .json(&json!({ "ownerUserId": owner_id, "enterpriseId": "ent-spec013" }))
        .send()
        .await
        .unwrap();
    assert_eq!(frz.status(), 200);
    assert!(!state.host_bridge.relay.is_online(m_emp).await);
    assert!(cli_emp.poll("Employee Mac", None).await.is_err());

    // Trigger 3: Enterprise host-machine policy turned OFF cascades to ALL active machines!
    let (m_pol, _cli_pol) = enroll_and_connect(bearer2.clone(), "Policy Mac").await;
    assert!(state.host_bridge.relay.is_online(m_pol).await);
    let pol_off = http
        .patch(format!(
            "{base_url}/api/internal/execution-environments/host-machine-policy"
        ))
        .bearer_auth(&control_tok)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(pol_off.status(), 200);
    assert!(!state.host_bridge.relay.is_online(m_pol).await);

    // Trigger 4: DELETE /api/v0/machines/:id disconnects active machine immediately!
    let (m_del, _cli_del) = enroll_and_connect(bearer2.clone(), "Delete Mac").await;
    assert!(state.host_bridge.relay.is_online(m_del).await);
    let del = http
        .delete(format!("{base_url}/api/v0/machines/{m_del}"))
        .bearer_auth(&bearer2)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);
    assert!(!state.host_bridge.relay.is_online(m_del).await);
}

// ===========================================================================
// Round-1 Review Remediation Regression Suite (P0-1, P1-1..P1-7, P2)
// ===========================================================================

#[tokio::test]
async fn p0_1_cross_user_enrollment_hijack_rejected_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_user_a, bearer_a) = seed_user_and_token(&pool, "hijack_victim_a").await;
    let (_user_b, bearer_b) = seed_user_and_token(&pool, "hijack_attacker_b").await;
    let (addr, state, _ctrl) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    // User A enrolls machine M1, connects relay, and configures M1 in browser_network sourceOrder.
    let m1 = Uuid::now_v7();
    let client_a = MachineEnrollmentClient::new(&base_url).unwrap();
    let _creds_a = client_a
        .enroll(
            &bearer_a,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "User A Laptop".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _conn_a = client_a.connect().await.unwrap();
    assert!(state.host_bridge.relay.is_online(m1).await);

    let bn_init: Value = http
        .get(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer_a)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rev = bn_init["revision"].as_u64().unwrap();
    let patch_ok = http
        .patch(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer_a)
        .json(&json!({
            "expectedRevision": rev,
            "sourceOrder": [m1.to_string(), "server"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_ok.status(), 200);

    // User B tries to hijack User A's `machineId` via `POST /api/v0/machines/enroll` -> MUST 409!
    let attack = http
        .post(format!("{base_url}/api/v0/machines/enroll"))
        .bearer_auth(&bearer_b)
        .json(&json!({
            "machineId": m1,
            "label": "Attacker Takeover",
            "deviceKind": "desktop"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        attack.status(),
        409,
        "Cross-user enroll with another user's machineId MUST be rejected with 409"
    );
    let err_json: Value = attack.json().await.unwrap();
    assert_eq!(err_json["error"]["code"], "machine_id_conflict");

    // User A's relay, credentials, and browser_network sourceOrder MUST remain completely untouched!
    assert!(state.host_bridge.relay.is_online(m1).await);
    client_a
        .heartbeat("User A Laptop", None)
        .await
        .expect("User A credential and relay connection must remain valid");
    let bn_after: Value = http
        .get(format!("{base_url}/api/v0/server-settings/browser-network"))
        .bearer_auth(&bearer_a)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bn_after["sourceOrder"][0], m1.to_string());
}

#[tokio::test]
async fn p1_2_long_poll_client_abort_resets_poll_in_flight_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_uid, bearer) = seed_user_and_token(&pool, "poll_abort_owner").await;
    let (addr, _state, _ctrl) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    let m1 = Uuid::now_v7();
    let cli = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = cli
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Abort Poll Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = cli.connect().await.unwrap();

    // Start a 5-second long-poll and violently abort the client HTTP task mid-flight!
    let poll_url = format!("{base_url}/api/v0/machines/channel/poll");
    let abort_http = http.clone();
    let cred_clone = creds.credential.clone();
    let url_clone = poll_url.clone();
    let aborted_task = tokio::spawn(async move {
        let _ = abort_http
            .post(&url_clone)
            .bearer_auth(&cred_clone)
            .header("x-botseat-machine-id", m1.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .json(&json!({ "timeoutMs": 5000, "label": "Abort Poll Mac" }))
            .send()
            .await;
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    aborted_task.abort();
    let _ = aborted_task.await;
    // Allow TCP FIN to propagate and Axum handler Future to drop its PollInFlightGuard
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Immediate next `/poll` MUST return 200 OK (NOT permanently stuck at `409 machine_poll_busy`)!
    let next_poll = http
        .post(&poll_url)
        .bearer_auth(&creds.credential)
        .header("x-botseat-machine-id", m1.to_string())
        .header("x-botseat-connection-id", conn_id.to_string())
        .json(&json!({ "timeoutMs": 100, "label": "Abort Poll Mac" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        next_poll.status(),
        200,
        "After mid-flight client disconnect, poll_in_flight must reset via RAII Drop guard"
    );
}

#[tokio::test]
async fn p1_3_p1_4_enterprise_isolation_multi_computer_stream_remapping_and_revoke_route_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_user_and_token(&pool, "bn_multi_owner").await;
    let http = reqwest::Client::new();

    // --- Part A (P1-3): Enterprise high-isolation/dedicated computer MUST NEVER use employee host egress ---
    let (ent_addr, ent_state, ent_ctrl) = spawn_server(pool.clone(), true).await;
    let ent_base = format!("http://{ent_addr}");
    // Enable enterprise host-machine policy
    let pol_on = http
        .patch(format!(
            "{ent_base}/api/internal/execution-environments/host-machine-policy"
        ))
        .bearer_auth(&ent_ctrl)
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(pol_on.status(), 200);

    let now = Utc::now();
    let dedicated_comp_id = new_uuid_v7();
    ComputersRepo::new(pool.clone())
        .insert(&Computer {
            id: dedicated_comp_id,
            owner_user_id: owner_id.clone(),
            enterprise_id: Some("ent-spec013".into()),
            name: "Dedicated High-Iso Box".into(),
            role: ComputerRole::Dedicated,
            lifecycle_state: ComputerLifecycleState::Ready,
            isolation_rank: 2,
            base_url: "http://127.0.0.1:8790".into(),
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

    // Enroll employee host machine with `allow_browser_egress = true` and connect provider WS
    let ent_caps = "bot_ownership_guard_v1,enterprise_disconnect_fail_closed_v1,hide_model_settings_v1,space_isolation_v1";
    let ent_m = Uuid::now_v7();
    let ent_cli = MachineEnrollmentClient::new(&ent_base)
        .unwrap()
        .with_client_capabilities(ent_caps);
    let ent_creds = ent_cli
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: ent_m,
                label: "Emp Laptop".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let ent_conn_id = ent_cli.connect().await.unwrap();
    let grant_ent = http
        .post(format!("{ent_base}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .header("x-botseat-client-capabilities", ent_caps)
        .json(&json!({
            "machineId": ent_m,
            "scopeType": "bot",
            "scopeId": "ent-bot-1",
            "allowedCapabilities": ["browser_egress"],
            "allowBrowserEgress": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(grant_ent.status(), 200);

    let ent_dep_id = ent_cli.fetch_browser_network_identity().await.unwrap();
    let ent_consent_tmp = tempfile::tempdir().unwrap();
    let ent_consent =
        NetworkConsentStore::open(ent_consent_tmp.path().join("consent.json")).unwrap();
    ent_consent
        .set_consent(&ent_base, ent_dep_id, true)
        .unwrap();
    let ent_engine = Arc::new(BrowserNetworkProviderEngine::new(
        BrowserNetworkProviderConfig {
            server_url: ent_base.clone(),
            deployment_id: ent_dep_id,
            machine_id: ent_m,
            credential: ent_creds.credential.clone(),
            connection_id: ent_conn_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
    ));
    assert!(ent_engine.assert_local_consent(&ent_consent).is_ok());
    let ent_cancel = CancellationToken::new();
    let ent_eng_clone = Arc::clone(&ent_engine);
    let ent_c = ent_cancel.clone();
    let ent_task = tokio::spawn(async move {
        let _ = ent_eng_clone.run_session(None, ent_c).await;
    });
    for _ in 0..30 {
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

    // Dedicated high-isolation computer connects carrying `computerId` -> MUST get `mode = "server"` & reject `Open`!
    let mut ded_req = format!(
        "ws://{ent_addr}/api/internal/browser-network/channel?computerId={dedicated_comp_id}"
    )
    .into_client_request()
    .unwrap();
    ded_req.headers_mut().insert(
        "authorization",
        format!("Bearer {ent_ctrl}").parse().unwrap(),
    );
    ded_req
        .headers_mut()
        .insert("sec-websocket-protocol", NETWORK_PROTOCOL.parse().unwrap());
    let (mut ded_ws, _) = tokio_tungstenite::connect_async(ded_req).await.unwrap();
    let mut saw_server_only_route = false;
    for _ in 0..5 {
        let msg = tokio::time::timeout(Duration::from_secs(3), ded_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            if f.frame_type == MuxFrameType::Control
                && let Ok(ControlMessage::Route {
                    mode, machine_id, ..
                }) = f.parse_control()
            {
                assert_eq!(mode, "server");
                assert!(machine_id.is_none());
                saw_server_only_route = true;
                break;
            }
        }
    }
    assert!(
        saw_server_only_route,
        "Dedicated high-isolation computer must receive server-only Route frame"
    );

    // Attempting `Open` from dedicated high-isolation computer MUST be rejected with `env_host_machine_unauthorized`!
    let forbidden_open = MuxFrame::open(
        1,
        &OpenTarget {
            host: "example.com".into(),
            port: 80,
            epoch: "any-epoch".into(),
        },
    )
    .unwrap();
    ded_ws
        .send(TungMsg::Binary(forbidden_open.encode().unwrap().into()))
        .await
        .unwrap();
    let err_msg = tokio::time::timeout(Duration::from_secs(3), ded_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    if let TungMsg::Binary(b) = err_msg {
        let f = MuxFrame::decode(&b).unwrap();
        assert_eq!(f.frame_type, MuxFrameType::Error);
        assert_eq!(
            f.parse_error().unwrap().code,
            "env_host_machine_unauthorized"
        );
    } else {
        panic!("Expected binary Error frame");
    }
    ent_cancel.cancel();
    let _ = ent_task.await;
    let _ = ded_ws.close(None).await;

    // --- Part B (P1-4 + P2): Two concurrent computers using identical `stream_id = 1` + unknown stream drop + revoke Route broadcast ---
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");

    // Local TCP echo server
    let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let _ = sock.write_all(&buf[..n]).await;
                }
            });
        }
    });

    let m1 = Uuid::now_v7();
    let host_cli = MachineEnrollmentClient::new(&base_url).unwrap();
    let creds = host_cli
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Shared Exit Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let conn_id = host_cli.connect().await.unwrap();
    let dep_id = host_cli.fetch_browser_network_identity().await.unwrap();
    let consent_tmp = tempfile::tempdir().unwrap();
    let consent = NetworkConsentStore::open(consent_tmp.path().join("consent.json")).unwrap();
    consent.set_consent(&base_url, dep_id, true).unwrap();

    let engine = Arc::new(BrowserNetworkProviderEngine::with_network(
        BrowserNetworkProviderConfig {
            server_url: base_url.clone(),
            deployment_id: dep_id,
            machine_id: m1,
            credential: creds.credential.clone(),
            connection_id: conn_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
        Arc::new(TestPublicDns("93.184.216.34".parse().unwrap())),
        Arc::new(LoopbackRedirectDialer(echo_addr)),
    ));
    assert!(engine.assert_local_consent(&consent).is_ok());
    let prov_cancel = CancellationToken::new();
    let eng_c = Arc::clone(&engine);
    let pc = prov_cancel.clone();
    let prov_task = tokio::spawn(async move {
        let _ = eng_c.run_session(None, pc).await;
    });
    for _ in 0..30 {
        if state.host_bridge.browser_network.has_provider(m1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Connect two distinct computer WS peers (`comp_a` and `comp_b`)
    let connect_comp = |comp_id: Uuid| {
        let ctrl = control_tok.clone();
        async move {
            let mut req =
                format!("ws://{addr}/api/internal/browser-network/channel?computerId={comp_id}")
                    .into_client_request()
                    .unwrap();
            req.headers_mut()
                .insert("authorization", format!("Bearer {ctrl}").parse().unwrap());
            req.headers_mut()
                .insert("sec-websocket-protocol", NETWORK_PROTOCOL.parse().unwrap());
            let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
            // Read initial Route frame to capture routeEpoch
            let mut epoch_val = None;
            for _ in 0..5 {
                let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                if let TungMsg::Binary(b) = msg {
                    let f = MuxFrame::decode(&b).unwrap();
                    if f.frame_type == MuxFrameType::Control
                        && let Ok(ControlMessage::Route {
                            machine_id, epoch, ..
                        }) = f.parse_control()
                        && machine_id.as_deref() == Some(m1.to_string().as_str())
                    {
                        epoch_val = Some(epoch);
                        break;
                    }
                }
            }
            (ws, epoch_val.expect("Expected active Route with m1"))
        }
    };

    let (mut ws_a, epoch_a) = connect_comp(new_uuid_v7()).await;
    let (mut ws_b, epoch_b) = connect_comp(new_uuid_v7()).await;
    assert_eq!(epoch_a, epoch_b);

    // BOTH computers open `stream_id = 1` concurrently!
    let open_a = MuxFrame::open(
        1,
        &OpenTarget {
            host: "example.com".into(),
            port: 80,
            epoch: epoch_a.clone(),
        },
    )
    .unwrap();
    let open_b = MuxFrame::open(
        1,
        &OpenTarget {
            host: "example.com".into(),
            port: 80,
            epoch: epoch_b.clone(),
        },
    )
    .unwrap();
    ws_a.send(TungMsg::Binary(open_a.encode().unwrap().into()))
        .await
        .unwrap();
    ws_b.send(TungMsg::Binary(open_b.encode().unwrap().into()))
        .await
        .unwrap();

    // Wait for `Ready(stream_id = 1)` on BOTH computers
    for ws in [&mut ws_a, &mut ws_b] {
        let mut ready = false;
        for _ in 0..10 {
            let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let TungMsg::Binary(b) = msg {
                let f = MuxFrame::decode(&b).unwrap();
                if f.frame_type == MuxFrameType::Ready && f.stream_id == 1 {
                    ready = true;
                    break;
                }
            }
        }
        assert!(ready, "Both computers must receive Ready(stream_id=1)");
    }

    // Send distinct payloads on `stream_id = 1` from each computer
    let payload_a = b"secret-stream-payload-from-computer-A";
    let payload_b = b"secret-stream-payload-from-computer-B";
    ws_a.send(TungMsg::Binary(
        MuxFrame::data(1, payload_a.to_vec())
            .unwrap()
            .encode()
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    ws_b.send(TungMsg::Binary(
        MuxFrame::data(1, payload_b.to_vec())
            .unwrap()
            .encode()
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();

    // Inject an unmapped/unknown provider frame (`stream_id = 9999`) directly into service -> MUST be dropped!
    state
        .host_bridge
        .browser_network
        .on_provider_frame(
            &pool,
            m1,
            MuxFrame::data(9999, b"rogue-cross-leak".to_vec()).unwrap(),
            false,
        )
        .await;

    // Verify compA receives ONLY payload_a on stream_id=1 (NEVER payload_b or stream 9999)!
    let mut recv_a = Vec::new();
    while recv_a.len() < payload_a.len() {
        let msg = tokio::time::timeout(Duration::from_secs(3), ws_a.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            assert_ne!(f.stream_id, 9999, "Unmapped stream 9999 must be dropped");
            if f.frame_type == MuxFrameType::Data && f.stream_id == 1 {
                recv_a.extend_from_slice(&f.payload);
            }
        }
    }
    assert_eq!(recv_a, payload_a);

    // Verify compB receives ONLY payload_b on stream_id=1 (NEVER payload_a or stream 9999)!
    let mut recv_b = Vec::new();
    while recv_b.len() < payload_b.len() {
        let msg = tokio::time::timeout(Duration::from_secs(3), ws_b.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            assert_ne!(f.stream_id, 9999, "Unmapped stream 9999 must be dropped");
            if f.frame_type == MuxFrameType::Data && f.stream_id == 1 {
                recv_b.extend_from_slice(&f.payload);
            }
        }
    }
    assert_eq!(recv_b, payload_b);

    // P2: Disable active provider M1 -> connected computer MUST receive BOTH `Invalidate` AND fresh `Route(mode="server")`!
    let dis = http
        .patch(format!("{base_url}/api/v0/machines/{m1}"))
        .bearer_auth(&bearer)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(dis.status(), 200);

    let mut saw_invalidate = false;
    let mut saw_server_route = false;
    for _ in 0..15 {
        let msg = tokio::time::timeout(Duration::from_secs(3), ws_a.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TungMsg::Binary(b) = msg {
            let f = MuxFrame::decode(&b).unwrap();
            if f.frame_type == MuxFrameType::Control {
                match f.parse_control() {
                    Ok(ControlMessage::Invalidate { .. }) => {
                        saw_invalidate = true;
                    }
                    Ok(ControlMessage::Route {
                        mode, machine_id, ..
                    }) if mode == "server" && machine_id.is_none() => {
                        saw_server_route = true;
                    }
                    _ => {}
                }
            }
            if saw_invalidate && saw_server_route {
                break;
            }
        }
    }
    assert!(saw_invalidate, "Revoke must broadcast Invalidate frame");
    assert!(
        saw_server_route,
        "Revoke must explicitly broadcast fresh Route(mode=server) frame"
    );

    prov_cancel.cancel();
    let _ = prov_task.await;
    let _ = ws_a.close(None).await;
    let _ = ws_b.close(None).await;
}

#[tokio::test]
async fn p1_7_cswsh_same_host_different_port_rejected_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_uid, bearer) = seed_user_and_token(&pool, "cswsh_port_owner").await;
    let (addr, _state, _ctrl) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");

    let m1 = Uuid::now_v7();
    let cli = MachineEnrollmentClient::new(&base_url).unwrap();
    let _ = cli
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "CSWSH Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();

    // Same host `127.0.0.1` but DIFFERENT port `9999` MUST be rejected (403)!
    let other_port = if addr.port() == 9999 { 9998 } else { 9999 };
    let mut bad_port_req = format!("ws://{addr}/api/v0/machines/{m1}/screen-stream")
        .into_client_request()
        .unwrap();
    bad_port_req
        .headers_mut()
        .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
    bad_port_req.headers_mut().insert(
        "origin",
        format!("http://127.0.0.1:{other_port}").parse().unwrap(),
    );
    bad_port_req.headers_mut().insert(
        "sec-websocket-protocol",
        SCREEN_STREAM_PROTOCOL.parse().unwrap(),
    );
    assert!(
        tokio_tungstenite::connect_async(bad_port_req)
            .await
            .is_err(),
        "Same-host different-port Origin MUST be rejected to prevent localhost CSWSH"
    );

    // Exact same scheme + host + port MUST succeed!
    let mut good_req = format!("ws://{addr}/api/v0/machines/{m1}/screen-stream")
        .into_client_request()
        .unwrap();
    good_req
        .headers_mut()
        .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
    good_req
        .headers_mut()
        .insert("origin", format!("http://{addr}").parse().unwrap());
    good_req.headers_mut().insert(
        "sec-websocket-protocol",
        SCREEN_STREAM_PROTOCOL.parse().unwrap(),
    );
    let (mut ok_ws, _) = tokio_tungstenite::connect_async(good_req)
        .await
        .expect("Exact same scheme://host:port Origin must succeed");
    let _ = ok_ws.close(None).await;
}

#[tokio::test]
async fn p1_1_host_bridge_worker_bidirectional_file_transfer_and_p2_guards_pg17() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (owner_id, bearer) = seed_user_and_token(&pool, "worker_xfer_owner").await;
    let (_other_uid, other_bearer) = seed_user_and_token(&pool, "worker_xfer_other").await;
    let (addr, _state, control_tok) = spawn_server(pool.clone(), false).await;
    let base_url = format!("http://{addr}");
    let http = reqwest::Client::new();

    let m1 = Uuid::now_v7();
    let host_cli = MachineEnrollmentClient::new(&base_url).unwrap();
    let _creds = host_cli
        .enroll(
            &bearer,
            &EnrollRequestPayload {
                machine_id: m1,
                label: "Worker Transfer Mac".into(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: None,
            },
        )
        .await
        .unwrap();
    let _ = host_cli.connect().await.unwrap();

    // Grant `allow_file_transfer = true` & `allow_host_shell = true`
    let g_val: Value = http
        .post(format!("{base_url}/api/v0/host-machine-grants"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": m1,
            "scopeType": "bot",
            "scopeId": "bot-xfer",
            "allowedCapabilities": ["file_transfer", "host_shell"],
            "allowFileTransfer": true,
            "allowHostShell": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let grant_id: Uuid = g_val["id"].as_str().unwrap().parse().unwrap();

    // Launch real reusable `HostBridgeWorker` confined to `host_dir`
    let host_dir = tempfile::tempdir().unwrap();
    let box_dir = tempfile::tempdir().unwrap();
    let worker = Arc::new(
        HostBridgeWorker::new(
            host_cli.clone(),
            m1,
            "Worker Transfer Mac",
            Arc::new(HostBridgeDispatcher::new()),
        )
        .with_confined_root(host_dir.path().to_path_buf()),
    );
    let worker_cancel = CancellationToken::new();
    let w_clone = Arc::clone(&worker);
    let wc = worker_cancel.clone();
    let worker_task = tokio::spawn(async move {
        let _ = w_clone.run(wc).await;
    });

    let comp_client = HostBridgeInternalClient::new(&base_url, &control_tok);

    // 1. Real bidirectional E2E #1: `CopyToBox` (1.5 MiB host file -> HostBridgeWorker streams PUT -> box downloads & verifies SHA-256)
    let host_src = host_dir.path().join("from_host_1_5mib.bin");
    let host_bytes: Vec<u8> = (0..(1536 * 1024))
        .map(|i| ((i * 31) & 0xFF) as u8)
        .collect();
    std::fs::write(&host_src, &host_bytes).unwrap();
    let box_dest = box_dir.path().join("arrived_in_box.bin");

    let init_to_box = comp_client
        .init_file_transfer(
            m1,
            &FileTransferInitRequest {
                direction: FileTransferDirection::CopyToBox,
                host_path: host_src.to_string_lossy().into_owned(),
                box_path: box_dest.to_string_lossy().into_owned(),
                byte_size: host_bytes.len() as u64,
                sha256: None,
                bot_id: Some("bot-xfer".into()),
                scope_type: Some("bot".into()),
                scope_id: Some("bot-xfer".into()),
            },
        )
        .await
        .unwrap();
    let dl_done = comp_client
        .download_box_file_streaming(m1, init_to_box.transfer_id, &box_dest)
        .await
        .unwrap();
    assert_eq!(dl_done.byte_size, host_bytes.len() as u64);
    assert_eq!(std::fs::read(&box_dest).unwrap(), host_bytes);

    // 2. Real bidirectional E2E #2: `CopyFromBox` (1.5 MiB box file -> box uploads -> server dispatches relay -> HostBridgeWorker pulls & writes atomically!)
    let box_src = box_dir.path().join("from_box_1_5mib.bin");
    let box_bytes: Vec<u8> = (0..(1536 * 1024))
        .map(|i| ((i * 17 + 7) & 0xFF) as u8)
        .collect();
    std::fs::write(&box_src, &box_bytes).unwrap();
    let host_dest = host_dir.path().join("arrived_on_host.bin");

    let init_from_box = comp_client
        .init_file_transfer(
            m1,
            &FileTransferInitRequest {
                direction: FileTransferDirection::CopyFromBox,
                host_path: host_dest.to_string_lossy().into_owned(),
                box_path: box_src.to_string_lossy().into_owned(),
                byte_size: box_bytes.len() as u64,
                sha256: None,
                bot_id: Some("bot-xfer".into()),
                scope_type: Some("bot".into()),
                scope_id: Some("bot-xfer".into()),
            },
        )
        .await
        .unwrap();
    let up_done = comp_client
        .upload_box_file_streaming(m1, init_from_box.transfer_id, &box_src)
        .await
        .unwrap();
    assert_eq!(up_done.byte_size, box_bytes.len() as u64);
    assert_eq!(std::fs::read(&host_dest).unwrap(), box_bytes);

    // 3. P2 security guards:
    // 3a. `/api/internal/machines/observe` without `ownerUserId` -> 400
    let obs_no_owner = http
        .get(format!("{base_url}/api/internal/machines/observe"))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(obs_no_owner.status(), 400);

    // 3b. `/api/internal/machines/screen` without `ownerUserId` or `botId` -> 400
    let scr_no_owner = http
        .get(format!("{base_url}/api/internal/machines/screen"))
        .bearer_auth(&control_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(scr_no_owner.status(), 400);

    // 3c. Cross-user `create_host_action_approval` -> 403
    let bad_appr = http
        .post(format!("{base_url}/api/v0/host-action-approvals"))
        .bearer_auth(&other_bearer)
        .json(&json!({
            "machineId": m1,
            "scopeType": "bot",
            "scopeId": "bot-xfer",
            "capability": "host_shell",
            "targetSummary": "Unauthorized approval attempt"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_appr.status(), 403);

    // 3d. Expired `host_action` approval cannot be decided (`409 approval_not_pending`)
    let exp_appr: Value = http
        .post(format!("{base_url}/api/v0/host-action-approvals"))
        .bearer_auth(&bearer)
        .json(&json!({
            "machineId": m1,
            "scopeType": "bot",
            "scopeId": "bot-xfer",
            "capability": "host_shell",
            "targetSummary": "Already expired action",
            "expiresAt": (Utc::now() - chrono::Duration::seconds(60)).to_rfc3339()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let exp_id = exp_appr["id"].as_str().unwrap();
    let exp_decide = http
        .post(format!(
            "{base_url}/api/v0/host-action-approvals/{exp_id}/decide"
        ))
        .bearer_auth(&bearer)
        .json(&json!({ "decision": "approve" }))
        .send()
        .await
        .unwrap();
    assert_eq!(exp_decide.status(), 409);

    // 4. Revoke grant -> worker exits cleanly & `ListMachines` reflects revoked flags
    let rev = http
        .delete(format!("{base_url}/api/v0/host-machine-grants/{grant_id}"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), 200);
    let _ = tokio::time::timeout(Duration::from_secs(3), worker_task).await;
    worker_cancel.cancel();

    let obs_after = comp_client
        .list_machines(Some(&owner_id), Some("bot"), Some("bot-xfer"))
        .await
        .unwrap();
    assert_eq!(obs_after.len(), 1);
    assert!(!obs_after[0].online);
}
