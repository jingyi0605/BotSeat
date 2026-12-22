//! Unit & loopback tests for `BrowserNetworkProviderEngine`, `MuxStreamTable`,
//! `NetworkConsentStore`, Public-Only DNS/IP policy, `DesktopNetworkWatcher`, and
//! `MobileNetworkLifecycle` (`FP-092`).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{DEFAULT_STREAM_WINDOW, MAX_QUEUE_BYTES, MAX_STREAMS, OpenTarget};
use botseat_host_bridge::browser_network::provider_engine::dial_public_target;
use botseat_host_bridge::browser_network::{
    DesktopNetworkWatcher, DnsResolver, MobileNetworkLifecycle, MobileSharingState, MuxStreamTable,
    NetworkConsentStore, TcpDialer,
};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct MockDns(Vec<IpAddr>);

#[async_trait]
impl DnsResolver for MockDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, CoreError> {
        Ok(self.0.clone())
    }
}

struct CountingDialer(Arc<AtomicUsize>);

#[async_trait]
impl TcpDialer for CountingDialer {
    async fn connect(&self, _addr: SocketAddr) -> Result<TcpStream, CoreError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(CoreError::unavailable("connect_failed", "mock dialer"))
    }
}

#[test]
fn consent_store_isolates_by_server_url_and_deployment_id() {
    let tmp = tempfile::tempdir().unwrap();
    let store = NetworkConsentStore::open(tmp.path().join("consent.json")).unwrap();
    let dep1 = Uuid::now_v7();
    let dep2 = Uuid::now_v7();

    assert!(
        !store
            .is_consented("https://BotSeat.Example:8787/", dep1)
            .unwrap()
    );
    store
        .set_consent("https://BotSeat.Example:8787/", dep1, true)
        .unwrap();
    assert!(
        store
            .is_consented("https://botseat.example:8787", dep1)
            .unwrap()
    );
    assert!(
        !store
            .is_consented("https://botseat.example:8787", dep2)
            .unwrap()
    );
    assert!(
        !store
            .is_consented("https://other.example:8787", dep1)
            .unwrap()
    );

    store.revoke("https://botseat.example:8787", dep1).unwrap();
    assert!(
        !store
            .is_consented("https://botseat.example:8787", dep1)
            .unwrap()
    );
}

#[test]
fn mux_stream_table_enforces_64_cap_epoch_fencing_and_16mib_queue() {
    let mut mux = MuxStreamTable::new(DEFAULT_STREAM_WINDOW);
    mux.set_epoch("epoch-1".into(), DEFAULT_STREAM_WINDOW);

    // Reject stale epoch
    assert_eq!(
        mux.open_stream(1, "epoch-0").unwrap_err().code(),
        "network_epoch_stale"
    );

    // Open max 64 streams
    let mut tokens = Vec::new();
    for sid in 1..=(MAX_STREAMS as u32) {
        tokens.push(mux.open_stream(sid, "epoch-1").unwrap());
    }
    assert_eq!(mux.active_count(), MAX_STREAMS);

    // 65th stream rejected with provider_capacity_exceeded
    assert_eq!(
        mux.open_stream(65, "epoch-1").unwrap_err().code(),
        "provider_capacity_exceeded"
    );

    // Queue ceiling 16 MiB
    mux.enqueue_bytes(1, MAX_QUEUE_BYTES).unwrap();
    assert_eq!(
        mux.enqueue_bytes(2, 1).unwrap_err().code(),
        "provider_queue_exceeded"
    );

    // Epoch switch fences & cancels EVERY active stream and resets queued bytes!
    let fenced = mux.set_epoch("epoch-2".into(), DEFAULT_STREAM_WINDOW);
    assert_eq!(fenced.len(), MAX_STREAMS);
    assert_eq!(mux.active_count(), 0);
    assert_eq!(mux.total_queued_bytes(), 0);
    assert!(tokens.iter().all(CancellationToken::is_cancelled));

    // Half-close Fin tracking
    mux.open_stream(10, "epoch-2").unwrap();
    assert!(!mux.mark_peer_fin(10));
    assert_eq!(mux.active_count(), 1);
    assert!(mux.mark_local_fin(10));
    assert_eq!(mux.active_count(), 0);
}

#[tokio::test]
async fn public_only_dialer_blocks_private_ipv6_transitions_and_mixed_dns() {
    let dial_count = Arc::new(AtomicUsize::new(0));
    let dialer = CountingDialer(Arc::clone(&dial_count));
    let cancel = CancellationToken::new();

    // Mixed DNS (one public + one private) MUST block without dialing!
    let mixed_dns = MockDns(vec![
        "1.1.1.1".parse().unwrap(),
        "192.168.1.50".parse().unwrap(),
    ]);
    let target = OpenTarget {
        host: "rebind.example.com".into(),
        port: 443,
        epoch: "ep-1".into(),
    };
    let err = dial_public_target(&target, &mixed_dns, &dialer, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "destination_blocked");
    assert_eq!(dial_count.load(Ordering::SeqCst), 0);

    // IPv6 NAT64 / Teredo / 6to4 / 3fff::/20 transition prefixes blocked without dialing!
    for bad_ip in [
        "64:ff9b::1.1.1.1",
        "64:ff9b:1::1",
        "2001::1",
        "2002:c000:0204::1",
        "3fff::1",
        "127.0.0.1",
        "10.0.0.1",
    ] {
        let t = OpenTarget {
            host: bad_ip.into(),
            port: 443,
            epoch: "ep-1".into(),
        };
        let err = dial_public_target(&t, &mixed_dns, &dialer, &cancel)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "destination_blocked");
    }
    assert_eq!(dial_count.load(Ordering::SeqCst), 0);

    // Pure public DNS answers DO proceed to Happy Eyeballs dialing
    let public_dns = MockDns(vec![
        "1.1.1.1".parse().unwrap(),
        "2606:4700:4700::1111".parse().unwrap(),
    ]);
    let _ = dial_public_target(&target, &public_dns, &dialer, &cancel).await;
    assert_eq!(dial_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn desktop_watcher_and_mobile_lifecycle_fence_immediately_on_network_or_background() {
    // 1. Desktop interface fingerprint change cancels session
    let watcher = DesktopNetworkWatcher::new(Duration::from_millis(20));
    let cancel = CancellationToken::new();
    let tick_count = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&tick_count);
    let c2 = cancel.clone();
    let task = tokio::spawn(async move {
        watcher
            .watch(
                move || {
                    let n = tc.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        vec!["192.168.1.10".to_owned()]
                    } else {
                        vec!["10.20.30.40".to_owned()]
                    }
                },
                c2,
            )
            .await;
    });
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert!(cancel.is_cancelled());

    // 2. Mobile Android FGS / iOS Active Scene lifecycle
    let mobile = MobileNetworkLifecycle::new();
    assert!(!mobile.may_publish_lease());
    let tok1 = mobile.on_foreground_active();
    assert!(mobile.may_publish_lease());
    assert!(!tok1.is_cancelled());

    // Network path switch cancels old session and returns fresh token
    let tok2 = mobile.on_network_path_changed().unwrap();
    assert!(tok1.is_cancelled());
    assert!(!tok2.is_cancelled());

    // Backgrounding immediately cancels session and forbids publishing fake ready leases!
    mobile.on_background_or_service_stopped(false);
    assert!(tok2.is_cancelled());
    assert_eq!(mobile.state(), MobileSharingState::SuspendedBackground);
    assert!(!mobile.may_publish_lease());
}
