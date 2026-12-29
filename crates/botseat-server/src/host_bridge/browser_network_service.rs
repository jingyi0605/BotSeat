//! Authoritative server-side `BrowserNetworkService` (`FP-092`, `FP-054`):
//! - Persists `source_order` (`sourceOrder`), `deployment_id`, `mode`, `revision`, and `by_computer`
//!   in `Spec 002` `system_settings(namespace = 'browser_network')`
//! - Real `botseat-browser-network.v1` 12-byte big-endian binary mux WS relay between Provider peers
//!   (`WSS /api/machines/channel/browser-network`, max 16) and Computer peers
//!   (`WSS /api/internal/browser-network/channel?computerId=...`)
//! - **Runtime enterprise anti-proliferation (`P1-3`)**: high-isolation (`isolation_rank > 0`) or
//!   dedicated (`role = 'dedicated'`) enterprise computers are pinned strictly to `"server"` only
//!   at both route-broadcast and `Open`-frame enforcement time.
//! - **Multi-computer stream ID remapping (`P1-4`)**: maps `(computer_peer_id, client_stream_id)`
//!   <-> `(provider_machine_id, proxy_stream_id)` bijectively so concurrent computers reusing
//!   `stream_id = 1` never collide; unknown provider stream IDs are logged & dropped (zero leakage).
//! - Immediate failover on disconnect / 6s lease expiry, 30s continuous-health anti-flap failback,
//!   `routeEpoch` fencing (`Invalidate` + fresh `Route` broadcast on every switch or revocation),
//!   and `/api/server-settings/browser-network/retry`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::enums::SettingsNamespace;
use botseat_core::host_bridge::{
    ControlMessage, DEFAULT_STREAM_WINDOW, FAILBACK_MS, LEASE_MS, MAX_PROVIDERS,
    MAX_SOURCE_ORDER_LEN, MuxFrame, MuxFrameType, normalize_source_order,
};
use botseat_core::network_policy::BrowserNetworkSettings;
use botseat_db::IdentityRepo;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkSourceView {
    pub id: String,
    pub online: bool,
    pub applied: bool,
    pub leased: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkRuntimeView {
    pub state: String,
    pub active_machine_id: Option<String>,
    pub route_epoch: String,
    pub stream_window: u32,
    pub ipv4_ready: bool,
    pub ipv6_ready: bool,
    pub sources: Vec<BrowserNetworkSourceView>,
}

struct ProviderPeer {
    tx: mpsc::Sender<MuxFrame>,
    cancel: CancellationToken,
    online_since: Instant,
    last_lease_at: Instant,
    max_window: u32,
    applied_epoch: Option<String>,
}

struct ComputerPeer {
    computer_id: Option<Uuid>,
    /// When `true` (high-isolation or dedicated enterprise computer), NEVER routes via any host machine!
    force_server_only: bool,
    tx: mpsc::Sender<MuxFrame>,
    cancel: CancellationToken,
    applied_epoch: Option<String>,
}

struct ServiceInner {
    deployment_id: Option<Uuid>,
    last_settings: BrowserNetworkSettings,
    route_epoch: String,
    active_source: String,
    stream_window: u32,
    providers: HashMap<Uuid, ProviderPeer>,
    computers: HashMap<Uuid, ComputerPeer>,
    /// Bijective per-computer stream ID remapping:
    /// `(computer_peer_id, client_stream_id) -> (proxy_stream_id, provider_machine_id)`
    client_to_proxy: HashMap<(Uuid, u32), (u32, Uuid)>,
    /// Reverse mapping:
    /// `(provider_machine_id, proxy_stream_id) -> (computer_peer_id, client_stream_id)`
    proxy_to_client: HashMap<(Uuid, u32), (Uuid, u32)>,
    next_proxy_stream_id: u32,
    seq: AtomicU64,
}

impl ServiceInner {
    fn alloc_proxy_stream_id(&mut self, provider_mid: Uuid) -> u32 {
        loop {
            let cand = self.next_proxy_stream_id;
            self.next_proxy_stream_id = self.next_proxy_stream_id.wrapping_add(1);
            if self.next_proxy_stream_id == 0 {
                self.next_proxy_stream_id = 1;
            }
            if cand != 0 && !self.proxy_to_client.contains_key(&(provider_mid, cand)) {
                return cand;
            }
        }
    }

    fn clear_all_stream_mappings(&mut self) {
        self.client_to_proxy.clear();
        self.proxy_to_client.clear();
    }

    fn effective_source_for_computer(&self, comp: &ComputerPeer, lease_ttl: Duration) -> String {
        if comp.force_server_only {
            return "server".to_owned();
        }
        if let Some(cid) = comp.computer_id
            && let Some(custom_order) = self.last_settings.by_computer.get(&cid.to_string())
        {
            let now = Instant::now();
            for src in custom_order {
                if src == "server" {
                    return "server".to_owned();
                }
                if let Ok(mid) = Uuid::parse_str(src)
                    && let Some(p) = self.providers.get(&mid)
                    && now.saturating_duration_since(p.last_lease_at) < lease_ttl
                {
                    return src.clone();
                }
            }
            return "server".to_owned();
        }
        self.active_source.clone()
    }
}

/// Authoritative router and 12-byte binary mux bridge for `botseat-browser-network.v1`.
pub struct BrowserNetworkService {
    inner: Mutex<ServiceInner>,
    lease_ttl: Duration,
    failback_stability: Duration,
}

impl Default for BrowserNetworkService {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserNetworkService {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ServiceInner {
                deployment_id: None,
                last_settings: BrowserNetworkSettings::default(),
                route_epoch: Uuid::now_v7().to_string(),
                active_source: "server".to_owned(),
                stream_window: DEFAULT_STREAM_WINDOW,
                providers: HashMap::new(),
                computers: HashMap::new(),
                client_to_proxy: HashMap::new(),
                proxy_to_client: HashMap::new(),
                next_proxy_stream_id: 1,
                seq: AtomicU64::new(1),
            }),
            lease_ttl: Duration::from_millis(LEASE_MS),
            failback_stability: Duration::from_millis(FAILBACK_MS),
        }
    }

    /// Ensure a stable UUID `deployment_id` is persisted in `system_settings(namespace = 'browser_network')`.
    pub async fn ensure_settings(
        &self,
        pool: &PgPool,
    ) -> Result<(i64, BrowserNetworkSettings, Uuid), CoreError> {
        let repo = IdentityRepo::new(pool.clone());
        let existing = repo
            .get_setting(SettingsNamespace::BrowserNetwork)
            .await
            .map_err(|e| e.to_core_error())?;

        let (mut db_ver, mut settings) = match existing {
            Some(row) => (
                row.version,
                serde_json::from_value::<BrowserNetworkSettings>(row.value).unwrap_or_default(),
            ),
            None => (0, BrowserNetworkSettings::default()),
        };

        let dep_id = match settings
            .deployment_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            Some(id) => id,
            None => {
                let fresh = Uuid::now_v7();
                settings.deployment_id = Some(fresh.to_string());
                if settings.source_order.is_empty() {
                    settings.source_order = vec!["server".to_owned()];
                }
                let val = serde_json::to_value(&settings).unwrap_or_else(|_| json!({}));
                let saved = repo
                    .upsert_setting(SettingsNamespace::BrowserNetwork, &val)
                    .await
                    .map_err(|e| e.to_core_error())?;
                db_ver = saved.version;
                fresh
            }
        };

        {
            let mut g = self.inner.lock().await;
            g.deployment_id = Some(dep_id);
            g.last_settings = settings.clone();
        }
        Ok((db_ver, settings, dep_id))
    }

    /// Register a newly connected provider peer (enforcing max `16` providers).
    pub async fn attach_provider(
        &self,
        machine_id: Uuid,
    ) -> Result<(mpsc::Receiver<MuxFrame>, CancellationToken), CoreError> {
        let mut g = self.inner.lock().await;
        if !g.providers.contains_key(&machine_id) && g.providers.len() >= MAX_PROVIDERS {
            return Err(CoreError::unavailable(
                "provider_capacity_exceeded",
                format!("Reached maximum {MAX_PROVIDERS} browser network providers"),
            ));
        }
        if let Some(old) = g.providers.remove(&machine_id) {
            old.cancel.cancel();
        }
        let (tx, rx) = mpsc::channel::<MuxFrame>(256);
        let cancel = CancellationToken::new();
        let now = Instant::now();
        g.providers.insert(
            machine_id,
            ProviderPeer {
                tx,
                cancel: cancel.clone(),
                online_since: now,
                last_lease_at: now,
                max_window: DEFAULT_STREAM_WINDOW,
                applied_epoch: None,
            },
        );
        Ok((rx, cancel))
    }

    /// Register a connected virtual computer peer (`WSS /api/internal/browser-network/channel`).
    pub async fn attach_computer(
        &self,
        pool: &PgPool,
        computer_id: Option<Uuid>,
        force_server_only: bool,
    ) -> Result<(Uuid, mpsc::Receiver<MuxFrame>, CancellationToken), CoreError> {
        let (_, settings, dep_id) = self.ensure_settings(pool).await?;
        let peer_id = Uuid::now_v7();
        let (tx, rx) = mpsc::channel::<MuxFrame>(256);
        let cancel = CancellationToken::new();
        let route_frame = {
            let mut g = self.inner.lock().await;
            g.last_settings = settings.clone();
            let comp = ComputerPeer {
                computer_id,
                force_server_only,
                tx: tx.clone(),
                cancel: cancel.clone(),
                applied_epoch: None,
            };
            let source = g.effective_source_for_computer(&comp, self.lease_ttl);
            let rf = build_route_frame_for_source(
                &g,
                dep_id,
                &settings,
                &source,
                comp.force_server_only,
            );
            g.computers.insert(peer_id, comp);
            rf
        };
        if let Ok(rf) = route_frame {
            let _ = tx.try_send(rf);
        }
        Ok((peer_id, rx, cancel))
    }

    pub async fn detach_computer(&self, peer_id: Uuid) {
        let resets: Vec<(mpsc::Sender<MuxFrame>, u32)> = {
            let mut g = self.inner.lock().await;
            g.computers.remove(&peer_id);
            let owned_keys: Vec<(Uuid, u32)> = g
                .client_to_proxy
                .keys()
                .filter(|(pid, _)| *pid == peer_id)
                .copied()
                .collect();
            let mut out = Vec::new();
            for key in owned_keys {
                if let Some((proxy_sid, provider_mid)) = g.client_to_proxy.remove(&key) {
                    g.proxy_to_client.remove(&(provider_mid, proxy_sid));
                    if let Some(p) = g.providers.get(&provider_mid) {
                        out.push((p.tx.clone(), proxy_sid));
                    }
                }
            }
            out
        };
        for (ptx, proxy_sid) in resets {
            if let Ok(rst) = MuxFrame::reset(proxy_sid) {
                let _ = ptx.try_send(rst);
            }
        }
    }

    /// Disconnect all active tunnel peers associated with a removed `computer_id`.
    pub async fn disconnect_computer_by_id(&self, computer_id: Uuid) -> usize {
        let matching: Vec<(Uuid, CancellationToken)> = {
            let g = self.inner.lock().await;
            g.computers
                .iter()
                .filter(|(_, peer)| peer.computer_id == Some(computer_id))
                .map(|(peer_id, peer)| (*peer_id, peer.cancel.clone()))
                .collect()
        };
        let count = matching.len();
        for (peer_id, cancel) in matching {
            cancel.cancel();
            self.detach_computer(peer_id).await;
        }
        count
    }

    /// Detach a provider peer and IMMEDIATELY failover + fence the old `routeEpoch`!
    pub async fn detach_provider(&self, pool: &PgPool, machine_id: Uuid) {
        let was_active = {
            let mut g = self.inner.lock().await;
            if let Some(old) = g.providers.remove(&machine_id) {
                old.cancel.cancel();
            }
            // Drop any stream mappings bound to this detached provider
            let stale_proxy_keys: Vec<(Uuid, u32)> = g
                .proxy_to_client
                .keys()
                .filter(|(mid, _)| *mid == machine_id)
                .copied()
                .collect();
            for pk in stale_proxy_keys {
                if let Some(client_key) = g.proxy_to_client.remove(&pk) {
                    g.client_to_proxy.remove(&client_key);
                }
            }
            g.active_source == machine_id.to_string()
        };
        if was_active {
            let _ = self.reconcile(pool, false, true).await;
        }
    }

    /// Handle an incoming 12-byte mux frame from a Provider peer (`machine_id`).
    pub async fn on_provider_frame(
        &self,
        pool: &PgPool,
        machine_id: Uuid,
        frame: MuxFrame,
        can_auto_register: bool,
    ) {
        match frame.frame_type {
            MuxFrameType::Control => {
                let Ok(ctrl) = frame.parse_control() else {
                    return;
                };
                match ctrl {
                    ControlMessage::Lease {
                        deployment_id,
                        max_window,
                        ..
                    } => {
                        let Ok((_, mut settings, expected_dep)) = self.ensure_settings(pool).await
                        else {
                            return;
                        };
                        if deployment_id != expected_dep.to_string() {
                            return;
                        }
                        let mut first_time_added = false;
                        let mid_str = machine_id.to_string();
                        if can_auto_register
                            && !settings.source_order.iter().any(|s| s == &mid_str)
                            && settings.source_order.len() < MAX_SOURCE_ORDER_LEN
                        {
                            // Insert before trailing `"server"`, preserving an explicitly pinned
                            // `"server"` at index 0 ONLY when another source already follows it.
                            if let Some(server_pos) =
                                settings.source_order.iter().position(|s| s == "server")
                            {
                                if server_pos == 0 && settings.source_order.len() > 1 {
                                    settings.source_order.push(mid_str.clone());
                                } else {
                                    settings.source_order.insert(server_pos, mid_str.clone());
                                }
                            } else {
                                settings.source_order.push(mid_str.clone());
                                settings.source_order.push("server".to_owned());
                            }
                            settings.revision += 1;
                            let val = serde_json::to_value(&settings).unwrap_or_else(|_| json!({}));
                            let _ = IdentityRepo::new(pool.clone())
                                .upsert_setting(SettingsNamespace::BrowserNetwork, &val)
                                .await;
                            first_time_added = true;
                        }

                        {
                            let mut g = self.inner.lock().await;
                            if let Some(p) = g.providers.get_mut(&machine_id) {
                                p.last_lease_at = Instant::now();
                                if max_window > 0 {
                                    p.max_window = max_window;
                                }
                            }
                        }

                        let _ = self.reconcile(pool, first_time_added, false).await;
                    }
                    ControlMessage::Applied { epoch, .. } => {
                        let mut g = self.inner.lock().await;
                        if let Some(p) = g.providers.get_mut(&machine_id) {
                            p.applied_epoch = Some(epoch);
                        }
                    }
                    _ => {}
                }
            }
            // Stream frames from Provider -> owning Computer peer using strict bijective mapping!
            MuxFrameType::Ready
            | MuxFrameType::Error
            | MuxFrameType::Data
            | MuxFrameType::Window
            | MuxFrameType::Fin
            | MuxFrameType::Reset => {
                let proxy_sid = frame.stream_id;
                let cleanup = matches!(frame.frame_type, MuxFrameType::Error | MuxFrameType::Reset);
                let routed = {
                    let mut g = self.inner.lock().await;
                    let mapping = if cleanup {
                        g.proxy_to_client.remove(&(machine_id, proxy_sid))
                    } else {
                        g.proxy_to_client.get(&(machine_id, proxy_sid)).copied()
                    };
                    let Some((peer_id, client_sid)) = mapping else {
                        tracing::warn!(
                            target: "botseat.server.browser_network",
                            machine_id = %machine_id,
                            proxy_stream_id = proxy_sid,
                            frame_type = ?frame.frame_type,
                            "Dropping unmapped or unknown provider stream frame"
                        );
                        return;
                    };
                    if cleanup {
                        g.client_to_proxy.remove(&(peer_id, client_sid));
                    }
                    g.computers
                        .get(&peer_id)
                        .map(|c| (c.tx.clone(), client_sid))
                };
                if let Some((tx, client_sid)) = routed {
                    let mut remapped = frame;
                    remapped.stream_id = client_sid;
                    let _ = tx.send(remapped).await;
                }
            }
            MuxFrameType::Open => {}
        }
    }

    /// Handle an incoming 12-byte mux frame from a Computer peer (`peer_id`).
    pub async fn on_computer_frame(&self, peer_id: Uuid, frame: MuxFrame) {
        match frame.frame_type {
            MuxFrameType::Control => {
                if let Ok(ControlMessage::Applied { epoch, .. }) = frame.parse_control() {
                    let mut g = self.inner.lock().await;
                    if let Some(c) = g.computers.get_mut(&peer_id) {
                        c.applied_epoch = Some(epoch);
                    }
                }
            }
            MuxFrameType::Open => {
                let client_sid = frame.stream_id;
                let Ok(target) = frame.parse_open() else {
                    if let Some(tx) = self.computer_tx(peer_id).await
                        && let Ok(ef) = MuxFrame::stream_error(client_sid, "invalid_open_frame")
                    {
                        let _ = tx.send(ef).await;
                    }
                    return;
                };

                let open_result: Result<(mpsc::Sender<MuxFrame>, u32), &'static str> = {
                    let mut g = self.inner.lock().await;
                    let Some(comp) = g.computers.get(&peer_id) else {
                        return;
                    };
                    // Enterprise high-isolation / dedicated computers MUST NEVER traverse employee host egress!
                    if comp.force_server_only {
                        Err("env_host_machine_unauthorized")
                    } else if target.epoch != g.route_epoch {
                        Err("network_epoch_stale")
                    } else if g.client_to_proxy.contains_key(&(peer_id, client_sid)) {
                        Err("stream_id_duplicate")
                    } else {
                        let eff_src = g.effective_source_for_computer(comp, self.lease_ttl);
                        if eff_src == "server" {
                            Err("network_device_unavailable")
                        } else if let Ok(provider_mid) = Uuid::parse_str(&eff_src)
                            && let Some(ptx) = g.providers.get(&provider_mid).map(|p| p.tx.clone())
                        {
                            let proxy_sid = g.alloc_proxy_stream_id(provider_mid);
                            g.client_to_proxy
                                .insert((peer_id, client_sid), (proxy_sid, provider_mid));
                            g.proxy_to_client
                                .insert((provider_mid, proxy_sid), (peer_id, client_sid));
                            Ok((ptx, proxy_sid))
                        } else {
                            Err("network_device_unavailable")
                        }
                    }
                };

                match open_result {
                    Ok((ptx, proxy_sid)) => {
                        let mut remapped = frame;
                        remapped.stream_id = proxy_sid;
                        let _ = ptx.send(remapped).await;
                    }
                    Err(code) => {
                        if let Some(tx) = self.computer_tx(peer_id).await
                            && let Ok(ef) = MuxFrame::stream_error(client_sid, code)
                        {
                            let _ = tx.send(ef).await;
                        }
                    }
                }
            }
            MuxFrameType::Data | MuxFrameType::Window | MuxFrameType::Fin | MuxFrameType::Reset => {
                let client_sid = frame.stream_id;
                let cleanup = matches!(frame.frame_type, MuxFrameType::Reset);
                let forward = {
                    let mut g = self.inner.lock().await;
                    let mapping = if cleanup {
                        g.client_to_proxy.remove(&(peer_id, client_sid))
                    } else {
                        g.client_to_proxy.get(&(peer_id, client_sid)).copied()
                    };
                    let Some((proxy_sid, provider_mid)) = mapping else {
                        tracing::warn!(
                            target: "botseat.server.browser_network",
                            peer_id = %peer_id,
                            client_stream_id = client_sid,
                            frame_type = ?frame.frame_type,
                            "Dropping unowned computer stream frame"
                        );
                        return;
                    };
                    if cleanup {
                        g.proxy_to_client.remove(&(provider_mid, proxy_sid));
                    }
                    g.providers
                        .get(&provider_mid)
                        .map(|p| (p.tx.clone(), proxy_sid))
                };
                if let Some((ptx, proxy_sid)) = forward {
                    let mut remapped = frame;
                    remapped.stream_id = proxy_sid;
                    let _ = ptx.send(remapped).await;
                }
            }
            MuxFrameType::Ready | MuxFrameType::Error => {}
        }
    }

    async fn computer_tx(&self, peer_id: Uuid) -> Option<mpsc::Sender<MuxFrame>> {
        self.inner
            .lock()
            .await
            .computers
            .get(&peer_id)
            .map(|c| c.tx.clone())
    }

    /// Reconcile active egress source against `sourceOrder`, enforcing:
    /// - Immediate failover when active source is offline or lease expired (`6 s`)
    /// - 30-second continuous health stability before automatic failback (unless `prefer_first == true`)
    /// - New UUID `routeEpoch` + broadcast `Control(Invalidate)` + per-peer `Control(Route)`
    ///   (always keeping `force_server_only` computers strictly on `"server"`).
    pub async fn reconcile(
        &self,
        pool: &PgPool,
        prefer_first: bool,
        force_fence: bool,
    ) -> Result<BrowserNetworkRuntimeView, CoreError> {
        let (_, settings, dep_id) = self.ensure_settings(pool).await?;
        let order = normalize_source_order(&settings.source_order)
            .unwrap_or_else(|_| vec!["server".to_owned()]);
        let now = Instant::now();

        let (direct_sends, runtime) = {
            let mut g = self.inner.lock().await;
            g.last_settings = settings.clone();
            let lease_ttl = self.lease_ttl;
            let failback_dur = self.failback_stability;

            let is_source_alive = |src: &str, g: &ServiceInner| -> Option<Instant> {
                if src == "server" {
                    return Some(now - failback_dur);
                }
                let mid = Uuid::parse_str(src).ok()?;
                let p = g.providers.get(&mid)?;
                if now.saturating_duration_since(p.last_lease_at) < lease_ttl {
                    Some(p.online_since)
                } else {
                    None
                }
            };

            let current_alive = is_source_alive(&g.active_source, &g).is_some()
                && order.iter().any(|s| s == &g.active_source);

            let chosen = if prefer_first || !current_alive {
                order
                    .iter()
                    .find(|s| is_source_alive(s, &g).is_some())
                    .cloned()
                    .unwrap_or_else(|| "server".to_owned())
            } else {
                let cur_idx = order
                    .iter()
                    .position(|s| s == &g.active_source)
                    .unwrap_or(order.len());
                let mut picked = g.active_source.clone();
                for cand in order.iter().take(cur_idx) {
                    if let Some(since) = is_source_alive(cand, &g)
                        && now.saturating_duration_since(since) >= failback_dur
                    {
                        picked = cand.clone();
                        break;
                    }
                }
                picked
            };

            let changed = chosen != g.active_source || force_fence;
            let mut sends: Vec<(mpsc::Sender<MuxFrame>, MuxFrame)> = Vec::new();

            if changed {
                g.active_source = chosen.clone();
                g.route_epoch = Uuid::now_v7().to_string();
                g.clear_all_stream_mappings();
                for p in g.providers.values_mut() {
                    p.applied_epoch = None;
                }
                for c in g.computers.values_mut() {
                    c.applied_epoch = None;
                }
                if let Ok(mid) = Uuid::parse_str(&chosen)
                    && let Some(p) = g.providers.get(&mid)
                {
                    g.stream_window = p.max_window;
                } else {
                    g.stream_window = DEFAULT_STREAM_WINDOW;
                }

                let inv_seq = g.seq.fetch_add(1, Ordering::Relaxed);
                let inv_frame =
                    MuxFrame::control_json(&ControlMessage::Invalidate { sequence: inv_seq }).ok();
                let global_route =
                    build_route_frame_for_source(&g, dep_id, &settings, &g.active_source, false)
                        .ok();

                for p in g.providers.values() {
                    if let Some(ref inv) = inv_frame {
                        sends.push((p.tx.clone(), inv.clone()));
                    }
                    if let Some(ref rf) = global_route {
                        sends.push((p.tx.clone(), rf.clone()));
                    }
                }
                for comp in g.computers.values() {
                    if let Some(ref inv) = inv_frame {
                        sends.push((comp.tx.clone(), inv.clone()));
                    }
                    let comp_src = g.effective_source_for_computer(comp, lease_ttl);
                    if let Ok(rf) = build_route_frame_for_source(
                        &g,
                        dep_id,
                        &settings,
                        &comp_src,
                        comp.force_server_only,
                    ) {
                        sends.push((comp.tx.clone(), rf));
                    }
                }
            }

            let rt = build_runtime_view(&g, &order, now, lease_ttl);
            (sends, rt)
        };

        for (tx, frame) in direct_sends {
            let _ = tx.try_send(frame);
        }

        Ok(runtime)
    }

    /// Snapshot current runtime status without mutating epochs.
    pub async fn runtime_view(
        &self,
        settings: &BrowserNetworkSettings,
    ) -> BrowserNetworkRuntimeView {
        let order = if settings.source_order.is_empty() {
            vec!["server".to_owned()]
        } else {
            settings.source_order.clone()
        };
        let g = self.inner.lock().await;
        build_runtime_view(&g, &order, Instant::now(), self.lease_ttl)
    }

    /// Revoke a machine's provider WS immediately, bump `routeEpoch`, switch back to `"server"`,
    /// clear all active stream mappings, and broadcast BOTH `Invalidate` AND a fresh `Route` frame
    /// to every connected computer & surviving provider (`P2`)!
    pub async fn revoke_machine(&self, machine_id: Uuid) {
        let sends: Vec<(mpsc::Sender<MuxFrame>, MuxFrame)> = {
            let mut g = self.inner.lock().await;
            if let Some(old) = g.providers.remove(&machine_id) {
                old.cancel.cancel();
            }
            if g.active_source == machine_id.to_string() {
                g.active_source = "server".to_owned();
                g.route_epoch = Uuid::now_v7().to_string();
                g.stream_window = DEFAULT_STREAM_WINDOW;
                g.clear_all_stream_mappings();
                for c in g.computers.values_mut() {
                    c.applied_epoch = None;
                }
                for p in g.providers.values_mut() {
                    p.applied_epoch = None;
                }
            } else {
                // Clean any mappings referencing the revoked machine
                let stale: Vec<(Uuid, u32)> = g
                    .proxy_to_client
                    .keys()
                    .filter(|(mid, _)| *mid == machine_id)
                    .copied()
                    .collect();
                for pk in stale {
                    if let Some(ck) = g.proxy_to_client.remove(&pk) {
                        g.client_to_proxy.remove(&ck);
                    }
                }
            }

            let dep_id = g.deployment_id.unwrap_or_else(Uuid::now_v7);
            let settings = g.last_settings.clone();
            let seq = g.seq.fetch_add(1, Ordering::Relaxed);
            let inv = MuxFrame::control_json(&ControlMessage::Invalidate { sequence: seq }).ok();
            let global_route =
                build_route_frame_for_source(&g, dep_id, &settings, &g.active_source, false).ok();

            let mut out = Vec::new();
            for p in g.providers.values() {
                if let Some(ref f) = inv {
                    out.push((p.tx.clone(), f.clone()));
                }
                if let Some(ref rf) = global_route {
                    out.push((p.tx.clone(), rf.clone()));
                }
            }
            for comp in g.computers.values() {
                if let Some(ref f) = inv {
                    out.push((comp.tx.clone(), f.clone()));
                }
                let src = g.effective_source_for_computer(comp, self.lease_ttl);
                if let Ok(rf) = build_route_frame_for_source(
                    &g,
                    dep_id,
                    &settings,
                    &src,
                    comp.force_server_only,
                ) {
                    out.push((comp.tx.clone(), rf));
                }
            }
            out
        };

        for (tx, frame) in sends {
            let _ = tx.try_send(frame);
        }
    }

    /// Helper for tests & diagnostics: check whether `machine_id` currently has an active provider WS.
    pub async fn has_provider(&self, machine_id: Uuid) -> bool {
        self.inner.lock().await.providers.contains_key(&machine_id)
    }

    pub async fn current_route_epoch(&self) -> String {
        self.inner.lock().await.route_epoch.clone()
    }

    /// Helper for integration tests verifying the 30-second anti-flap failback rule without sleeping 30s.
    pub async fn backdate_provider_online_since_for_test(&self, machine_id: Uuid, age: Duration) {
        let mut g = self.inner.lock().await;
        if let Some(p) = g.providers.get_mut(&machine_id) {
            p.online_since = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
        }
    }
}

fn build_route_frame_for_source(
    g: &ServiceInner,
    deployment_id: Uuid,
    settings: &BrowserNetworkSettings,
    source: &str,
    force_server_only: bool,
) -> Result<MuxFrame, CoreError> {
    let is_server = force_server_only || source == "server";
    let seq = g.seq.fetch_add(1, Ordering::Relaxed);
    let source_order = if force_server_only {
        vec!["server".to_owned()]
    } else {
        settings.source_order.clone()
    };
    MuxFrame::control_json(&ControlMessage::Route {
        sequence: seq,
        deployment_id: deployment_id.to_string(),
        mode: if is_server {
            "server".to_owned()
        } else {
            "device".to_owned()
        },
        machine_id: if is_server {
            None
        } else {
            Some(source.to_owned())
        },
        revision: settings.revision,
        source_order,
        epoch: g.route_epoch.clone(),
        stream_window: g.stream_window,
        available: true,
    })
}

fn build_runtime_view(
    g: &ServiceInner,
    order: &[String],
    now: Instant,
    lease_ttl: Duration,
) -> BrowserNetworkRuntimeView {
    let mut sources = Vec::with_capacity(order.len());
    for src in order {
        if src == "server" {
            sources.push(BrowserNetworkSourceView {
                id: "server".to_owned(),
                online: true,
                applied: true,
                leased: true,
            });
        } else if let Ok(mid) = Uuid::parse_str(src)
            && let Some(p) = g.providers.get(&mid)
        {
            let leased = now.saturating_duration_since(p.last_lease_at) < lease_ttl;
            let applied = p.applied_epoch.as_deref() == Some(g.route_epoch.as_str());
            sources.push(BrowserNetworkSourceView {
                id: src.clone(),
                online: true,
                applied,
                leased,
            });
        } else {
            sources.push(BrowserNetworkSourceView {
                id: src.clone(),
                online: false,
                applied: false,
                leased: false,
            });
        }
    }

    let (state, active_machine_id) = if g.active_source == "server" {
        ("server".to_owned(), None)
    } else if let Ok(mid) = Uuid::parse_str(&g.active_source)
        && let Some(p) = g.providers.get(&mid)
    {
        let applied = p.applied_epoch.as_deref() == Some(g.route_epoch.as_str());
        (
            if applied {
                "ready".to_owned()
            } else {
                "applying".to_owned()
            },
            Some(g.active_source.clone()),
        )
    } else {
        (
            "waiting_for_device".to_owned(),
            Some(g.active_source.clone()),
        )
    };

    BrowserNetworkRuntimeView {
        state,
        active_machine_id,
        route_epoch: g.route_epoch.clone(),
        stream_window: g.stream_window,
        ipv4_ready: true,
        ipv6_ready: false,
        sources,
    }
}

/// Shared helper to allow `Spec 007` and `Spec 013` routes to verify provider eligibility.
pub async fn check_provider_eligible(pool: &PgPool, is_enterprise: bool, machine_id: Uuid) -> bool {
    let repo = botseat_db::HostMachineGrantsRepo::new(pool.clone());
    let Ok(Some(machine)) = repo.get_host_machine_by_machine_id(machine_id).await else {
        return false;
    };
    crate::host_bridge::grants::HostMachineGrantService::can_use_as_browser_egress(
        pool,
        is_enterprise,
        &machine,
        None,
    )
    .await
    .unwrap_or(false)
}

#[allow(dead_code)]
fn _assert_send_sync(_: Arc<BrowserNetworkService>) {}
