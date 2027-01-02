//! `botseat-computer` HTTP `:8790` sandbox execution plane daemon (`FP-047`, `FP-054`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use botseat_computer::browser_tunnel::{
    BrowserTunnelConfig, start_configured_browser_tunnel, start_configured_egress_socks5_bridge,
};
use botseat_computer::network::browser_tunnel::DEFAULT_SOCKS5_PORT;
use botseat_computer::network::{DohProxyConfig, build_marked_tcp_socket, spawn_doh_udp_proxy};
use botseat_computer::{
    ComputerAppState, build_computer_router, routes::spawn_shell_revival_forwarder,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

#[tokio::main]
async fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    let port: u16 = std::env::var("BOTSEAT_COMPUTER_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8790);
    let control_token = std::env::var("BOTSEAT_CONTROL_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "dev-computer-token".to_owned());
    let workspace_root = std::env::var("BOTSEAT_WORKSPACE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/workspace"));
    let state_dir = std::env::var("BOTSEAT_COMPUTER_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/home/box/.botseat"));
    let box_store_root = std::env::var("BOTSEAT_BOX_STORE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/home/box/box-store"));

    let state = match ComputerAppState::initialize(
        control_token.clone(),
        workspace_root,
        state_dir,
        box_store_root,
    ) {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to initialize botseat-computer state");
            std::process::exit(1);
        }
    };

    let bg_cancel = CancellationToken::new();

    // Periodically enforce memory high-watermark LRU eviction (every 20s) and reclaim idle
    // Chromium processes (15m) + unviewed virtual desktop slots (30m) so long-running shared
    // containers stay bounded even under multi-bot bursts.
    let _idle_reaper_task = {
        let desktop_ttl_secs: u64 = std::env::var("BOTSEAT_DESKTOP_IDLE_TTL_SECS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(botseat_computer::screen::broker::DEFAULT_DESKTOP_IDLE_TTL_SECS);
        let browser_ttl_secs: u64 = std::env::var("BOTSEAT_BROWSER_IDLE_TTL_SECS")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(900);
        let reaper_state = state.clone();
        let reaper_cancel = bg_cancel.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(20));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            let mut tick_count: u8 = 0;
            loop {
                tokio::select! {
                    _ = reaper_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        tick_count = (tick_count + 1) % 3;
                        // 1. Reactive memory high-watermark LRU shedding every 20s.
                        let high_watermark = reaper_state.memory_evict_high_watermark_percent();
                        if high_watermark > 0.0 {
                            let mem_pct = reaper_state.telemetry.sample().resources.memory_percent;
                            if mem_pct >= high_watermark {
                                reaper_state.evict_for_pressure_or_cap(None).await;
                            }
                        }

                        // 2. Regular idle TTL reclamation every 60s (every 3rd tick).
                        if tick_count == 0 {
                            let protected = reaper_state.protected_desktop_bot_ids(None).await;
                            if browser_ttl_secs > 0 {
                                let _ = reaper_state
                                    .browser_runtime
                                    .reap_idle_instances(
                                        std::time::Duration::from_secs(browser_ttl_secs),
                                        &protected,
                                    )
                                    .await;
                            }
                            if desktop_ttl_secs > 0 {
                                let screens = Arc::clone(&reaper_state.screens);
                                let reaping = screens.begin_reap_idle_slots(
                                    std::time::Duration::from_secs(desktop_ttl_secs),
                                    &protected,
                                );
                                for slot_guard in reaping {
                                    // Stop Chromium BEFORE releasing the desktop slot back to `used_slots`
                                    // so another bot cannot contend on the same profile dir or debug port,
                                    // and the same bot cannot start a new browser until cleanup completes.
                                    let _ = reaper_state
                                        .browser_runtime
                                        .stop_bot(slot_guard.bot_id())
                                        .await;
                                    let _ = tokio::task::spawn_blocking(move || {
                                        let _ = slot_guard.finish();
                                    })
                                    .await;
                                }
                            }
                        }
                    }
                }
            }
        })
    };

    // Forward completed background shell quiet revivals to `botseat-server` when reachable.
    let _shell_revival_task = std::env::var("BOTSEAT_WORKER_INTERNAL_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|server_url| {
            let comp_id = std::env::var("BOTSEAT_COMPUTER_ID")
                .ok()
                .filter(|s| !s.trim().is_empty());
            info!(
                server_url = %server_url,
                "Background shell quiet-revival push forwarder enabled"
            );
            spawn_shell_revival_forwarder(state.clone(), server_url, comp_id, bg_cancel.clone())
        });

    // Wire local `:5353` DoH UDP proxy on startup unless explicitly disabled.
    let doh_enabled = std::env::var("BOTSEAT_DOH_ENABLED")
        .ok()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off"
            )
        })
        .unwrap_or(true);
    if doh_enabled {
        spawn_doh_udp_proxy(DohProxyConfig::default(), bg_cancel.clone());
    }

    // Auto-start real `BrowserTunnelClient` + local SOCKS5 (`:18791`) when server WS URL is configured,
    // or standalone local SOCKS5 bridge forwarding to Hub Gateway (`BOTSEAT_EGRESS_SOCKS5_URL`) when
    // only Gateway egress proxy is configured (`Spec 020`).
    // Under default fail-closed policy (`P1-1`), startup failure MUST exit instead of running fail-open!
    let mut tunnel_handle = None;
    let mut egress_bridge_handle = None;
    if let Some(tunnel_cfg) =
        BrowserTunnelConfig::from_env(&control_token, Some(Arc::clone(&state.network_reconciler)))
    {
        match start_configured_browser_tunnel(tunnel_cfg, &state, bg_cancel.clone()).await {
            Ok(Some(handle)) => {
                tunnel_handle = Some(handle);
            }
            Ok(None) => {
                warn!(
                    "BrowserTunnelClient failed to start with fail_closed disabled; continuing without tunnel"
                );
            }
            Err(e) => {
                error!(error = %e, "Fatal: BrowserTunnelClient startup failed under fail-closed policy; aborting startup");
                std::process::exit(1);
            }
        }
    } else if let Some(egress_socks5_url) = std::env::var("BOTSEAT_EGRESS_SOCKS5_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let socks5_bind_addr = std::env::var("BOTSEAT_BROWSER_SOCKS5_ADDR")
            .ok()
            .and_then(|s| s.trim().parse::<SocketAddr>().ok())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], DEFAULT_SOCKS5_PORT)));
        let fail_closed = std::env::var("BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off"
                )
            })
            .unwrap_or(true);
        match start_configured_egress_socks5_bridge(
            &egress_socks5_url,
            socks5_bind_addr,
            fail_closed,
            &state,
            bg_cancel.clone(),
        )
        .await
        {
            Ok(Some(handle)) => {
                egress_bridge_handle = Some(handle);
            }
            Ok(None) => {
                warn!(
                    "Standalone Hub Gateway SOCKS5 bridge failed to start with fail_closed disabled; continuing without bridge"
                );
            }
            Err(e) => {
                error!(error = %e, "Fatal: Standalone Hub Gateway SOCKS5 bridge startup failed under fail-closed policy; aborting startup");
                std::process::exit(1);
            }
        }
    }

    // Verify native SO_MARK=0x4f54 socket capability on Linux when tunnel mode is active.
    let probe_addr = SocketAddr::from(([127, 0, 0, 1], port));
    match build_marked_tcp_socket(probe_addr) {
        Ok(_) => info!("Native egress socket helper initialized (SO_MARK=0x4f54 ready on Linux)"),
        Err(e) => {
            warn!(error = %e, "SO_MARK=0x4f54 socket tagging unavailable (requires CAP_NET_ADMIN); continuing")
        }
    }

    let app = build_computer_router(state.clone());
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = match TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            error!(%addr, error = %e, "Failed to bind botseat-computer HTTP port");
            std::process::exit(1);
        }
    };
    info!(%addr, "botseat-computer 8790 sandbox execution plane listening");

    let shutdown_state = state.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            wait_for_shutdown_signal().await;
            info!("SIGTERM/SIGINT received; running bounded graceful shutdown");
            bg_cancel.cancel();
            if let Some(handle) = tunnel_handle.take() {
                handle.shutdown().await;
            }
            if let Some(handle) = egress_bridge_handle.take() {
                handle.shutdown().await;
            }
            shutdown_state.browser_runtime.stop_all().await;
            let active = shutdown_state.shells.active_shell_ids();
            if !active.is_empty() {
                info!(active_shells = ?active, "Stopping active background shells on shutdown");
                let _ = shutdown_state.shells.stop_for_bot(None);
            }
            let _ = shutdown_state.screens.release_screens(None);
            let _ = shutdown_state
                .box_store
                .snapshot_from_dir("workspace", &shutdown_state.workspace_root);
        })
        .await
        .unwrap_or_else(|e| {
            error!(error = %e, "botseat-computer server error");
            std::process::exit(1);
        });
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();
        match (sigterm.as_mut(), sigint.as_mut()) {
            (Some(t), Some(i)) => {
                tokio::select! {
                    _ = t.recv() => {}
                    _ = i.recv() => {}
                }
            }
            (Some(t), None) => {
                let _ = t.recv().await;
            }
            (None, Some(i)) => {
                let _ = i.recv().await;
            }
            (None, None) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
