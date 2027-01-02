//! Real Chromium process lifecycle & native WebSocket CDP session manager (`FP-050`).
//!
//! Launches Chromium on demand with `chromium_launch_args` (disabling QUIC and non-proxied
//! WebRTC UDP), connects via `NativeCdpClient`, and executes all 18 `BrowserToolExecutor` tools.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::browser::broker::{BrowserAuthoritySnapshot, BrowserBroker, BrowserProfileMode};
use crate::browser::cdp_client::{
    NativeCdpClient, chromium_launch_args_with_proxy, discover_page_debugger_ws_url,
};
use crate::browser::tools::{BrowserToolExecutor, BrowserToolRequest, BrowserToolResult};
use crate::screen::broker::{binary_exists, kill_child_process_group, sweep_slot_processes_linux};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInstanceStatus {
    pub bot_id: String,
    pub debug_port: u16,
    pub profile_dir: String,
    pub running: bool,
    pub pid: Option<u32>,
    pub cdp_connected: bool,
}

struct BrowserInstance {
    debug_port: u16,
    profile_dir: PathBuf,
    profile_mode: BrowserProfileMode,
    child: Option<Child>,
    cdp: Option<Arc<NativeCdpClient>>,
    external_ws_url: Option<String>,
    last_activity_at: Instant,
}

impl BrowserInstance {
    fn stop(&mut self) {
        self.cdp = None;
        if let Some(mut child) = self.child.take() {
            kill_child_process_group(&mut child);
        }
        // Also sweep any Chromium/crashpad/renderer processes attached to this profile or debug
        // port (covers dock-launched Chromium where `child` was `None` as well as escaped helpers).
        if self.external_ws_url.is_none() {
            sweep_slot_processes_linux("", None, &self.profile_dir, self.debug_port);
        }
    }
}

impl Drop for BrowserInstance {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct BrowserRuntimeManager {
    profiles_root: PathBuf,
    instances: Mutex<BTreeMap<String, BrowserInstance>>,
    socks5_proxy: std::sync::Mutex<Option<String>>,
}

impl BrowserRuntimeManager {
    pub fn new(profiles_root: PathBuf) -> Self {
        let initial_proxy = std::env::var("BOTSEAT_BROWSER_SOCKS5_PROXY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Self {
            profiles_root,
            instances: Mutex::new(BTreeMap::new()),
            socks5_proxy: std::sync::Mutex::new(initial_proxy),
        }
    }

    /// Configure the local SOCKS5 proxy URL (e.g., `socks5://127.0.0.1:18791`) passed to
    /// newly spawned Chromium instances so browser traffic strictly traverses the tunnel data plane.
    pub fn set_socks5_proxy(&self, proxy: Option<String>) {
        *self.socks5_proxy.lock().expect("socks5_proxy") = proxy;
    }

    pub fn socks5_proxy(&self) -> Option<String> {
        self.socks5_proxy.lock().expect("socks5_proxy").clone()
    }

    /// Register an external CDP WebSocket URL for a bot (useful in tests or external browser setups).
    pub async fn register_external_cdp_url(
        &self,
        bot_id: impl Into<String>,
        ws_url: impl Into<String>,
        debug_port: u16,
    ) {
        let bot_id = bot_id.into();
        let profile_dir = self.profiles_root.join(&bot_id);
        self.instances.lock().await.insert(
            bot_id,
            BrowserInstance {
                debug_port,
                profile_dir,
                profile_mode: BrowserProfileMode::Shared,
                child: None,
                cdp: None,
                external_ws_url: Some(ws_url.into()),
                last_activity_at: Instant::now(),
            },
        );
    }

    /// Execute one of the 18 standard `browser_*` tools against a real Chromium CDP instance,
    /// attaching to an already-running desktop Chromium on `debug_port` when present or
    /// launching Chromium on demand in its per-slot `profile_dir`.
    #[allow(clippy::too_many_arguments)]
    pub async fn call_tool(
        &self,
        bot_id: &str,
        debug_port: u16,
        display: Option<&str>,
        profile_dir: &Path,
        profile_mode: BrowserProfileMode,
        browser_broker: &BrowserBroker,
        req: &BrowserToolRequest,
    ) -> Result<BrowserToolResult, CoreError> {
        let (cdp, freshly_connected) = self
            .ensure_cdp_client(bot_id, debug_port, display, profile_dir, profile_mode)
            .await?;
        if freshly_connected && profile_mode == BrowserProfileMode::Shared {
            self.inject_shared_cookies(bot_id, &cdp, browser_broker)
                .await;
        }
        let executor = BrowserToolExecutor::new(cdp.as_ref());
        let result = match executor.execute(req).await {
            Ok(res) => Ok(res),
            Err(first_err) => {
                // If the WS dropped (e.g., browser restarted), clear cached client once and retry.
                {
                    let mut map = self.instances.lock().await;
                    if let Some(inst) = map.get_mut(bot_id) {
                        inst.cdp = None;
                    }
                }
                if first_err.contains("WebSocket") || first_err.contains("closed") {
                    let (cdp2, fresh2) = self
                        .ensure_cdp_client(bot_id, debug_port, display, profile_dir, profile_mode)
                        .await?;
                    if fresh2 && profile_mode == BrowserProfileMode::Shared {
                        self.inject_shared_cookies(bot_id, &cdp2, browser_broker)
                            .await;
                    }
                    let exec2 = BrowserToolExecutor::new(cdp2.as_ref());
                    exec2
                        .execute(req)
                        .await
                        .map_err(|e| CoreError::unavailable("browser_tool_failed", e))
                } else {
                    Err(CoreError::unavailable("browser_tool_failed", first_err))
                }
            }
        }?;

        if profile_mode == BrowserProfileMode::Shared {
            self.propagate_shared_cookies(bot_id, &cdp, browser_broker)
                .await;
        }
        Ok(result)
    }

    async fn inject_shared_cookies(
        &self,
        bot_id: &str,
        cdp: &NativeCdpClient,
        browser_broker: &BrowserBroker,
    ) {
        let Ok(snap) = browser_broker.read_shared_authority(bot_id) else {
            return;
        };
        if snap.cookies.is_empty() {
            return;
        }
        let _ = cdp
            .send_command("Network.enable", serde_json::json!({}))
            .await;
        let _ = cdp
            .send_command(
                "Network.setCookies",
                serde_json::json!({ "cookies": snap.cookies }),
            )
            .await;
    }

    async fn propagate_shared_cookies(
        &self,
        source_bot_id: &str,
        source_cdp: &NativeCdpClient,
        browser_broker: &BrowserBroker,
    ) {
        let Ok(resp) = source_cdp
            .send_command("Storage.getCookies", serde_json::json!({}))
            .await
        else {
            return;
        };
        let Some(cookies) = resp.get("cookies").and_then(|v| v.as_array()) else {
            return;
        };
        if cookies.is_empty() {
            return;
        }
        let delta = BrowserAuthoritySnapshot {
            cookies: cookies.clone(),
            ..BrowserAuthoritySnapshot::default()
        };
        if browser_broker
            .sync_from_shared_bot(source_bot_id, delta)
            .is_err()
        {
            return;
        }
        let peer_clients: Vec<Arc<NativeCdpClient>> = {
            let map = self.instances.lock().await;
            map.iter()
                .filter(|(id, inst)| {
                    id.as_str() != source_bot_id && inst.profile_mode == BrowserProfileMode::Shared
                })
                .filter_map(|(_, inst)| inst.cdp.clone())
                .collect()
        };
        for peer in peer_clients {
            let _ = peer
                .send_command("Network.enable", serde_json::json!({}))
                .await;
            let _ = peer
                .send_command(
                    "Network.setCookies",
                    serde_json::json!({ "cookies": cookies }),
                )
                .await;
        }
    }

    async fn ensure_cdp_client(
        &self,
        bot_id: &str,
        debug_port: u16,
        display: Option<&str>,
        requested_profile_dir: &Path,
        profile_mode: BrowserProfileMode,
    ) -> Result<(Arc<NativeCdpClient>, bool), CoreError> {
        let (external_ws, need_spawn, profile_dir, port) = {
            let mut map = self.instances.lock().await;
            if let Some(inst) = map.get_mut(bot_id) {
                inst.last_activity_at = Instant::now();
                if let Some(cdp) = &inst.cdp {
                    return Ok((Arc::clone(cdp), false));
                }
                let alive = match inst.child.as_mut() {
                    Some(c) => match c.try_wait() {
                        Ok(Some(_)) => {
                            // Clear already-reaped PID so `stop()` never signals a recycled PID.
                            inst.child = None;
                            false
                        }
                        Ok(None) => true,
                        Err(_) => false,
                    },
                    None => false,
                };
                (
                    inst.external_ws_url.clone(),
                    !alive && inst.external_ws_url.is_none(),
                    inst.profile_dir.clone(),
                    inst.debug_port,
                )
            } else {
                let dir = if requested_profile_dir.as_os_str().is_empty() {
                    self.profiles_root.join(bot_id)
                } else {
                    requested_profile_dir.to_path_buf()
                };
                (None, true, dir, debug_port)
            }
        };

        if let Some(ws_url) = external_ws {
            let client = Arc::new(
                NativeCdpClient::connect(&ws_url)
                    .await
                    .map_err(|e| CoreError::unavailable("cdp_connect_failed", e))?,
            );
            let mut map = self.instances.lock().await;
            if let Some(inst) = map.get_mut(bot_id) {
                inst.cdp = Some(Arc::clone(&client));
                inst.last_activity_at = Instant::now();
            }
            return Ok((client, true));
        }

        let http_base = format!("http://127.0.0.1:{port}");
        let mut pre_existing_ws: Option<String> = None;
        if need_spawn {
            // Probe whether a Chromium instance (e.g. launched via the XFCE desktop dock) is
            // already listening on `debug_port`. Attach to it directly instead of spawning a
            // duplicate `about:blank` window that covers the live browser on VNC.
            if let Ok(existing_ws) = discover_page_debugger_ws_url(&http_base).await {
                info!(
                    bot_id,
                    debug_port = port,
                    ws_url = %existing_ws,
                    "Attaching to already-running Chromium on slot debug port"
                );
                pre_existing_ws = Some(existing_ws);
                let mut map = self.instances.lock().await;
                map.entry(bot_id.to_owned()).or_insert(BrowserInstance {
                    debug_port: port,
                    profile_dir: profile_dir.clone(),
                    profile_mode,
                    child: None,
                    cdp: None,
                    external_ws_url: None,
                    last_activity_at: Instant::now(),
                });
            } else {
                // Remove and stop any stale entry BEFORE spawning a fresh Chromium so dropping
                // the old `BrowserInstance` cannot sweep the newly spawned process on the same
                // `profile_dir` / `debug_port`. Also re-check whether a concurrent caller already
                // spawned a live instance while we probed CDP.
                let (already_live, stale_old) = {
                    let mut map = self.instances.lock().await;
                    if let Some(existing) = map.get_mut(bot_id) {
                        if let Some(cdp) = &existing.cdp {
                            return Ok((Arc::clone(cdp), false));
                        }
                        let still_alive = match existing.child.as_mut() {
                            Some(c) => match c.try_wait() {
                                Ok(Some(_)) => {
                                    existing.child = None;
                                    false
                                }
                                Ok(None) => true,
                                Err(_) => false,
                            },
                            None => false,
                        };
                        if still_alive {
                            (true, None)
                        } else {
                            (false, map.remove(bot_id))
                        }
                    } else {
                        (false, None)
                    }
                };

                if let Some(mut old) = stale_old {
                    let _ = tokio::task::spawn_blocking(move || old.stop()).await;
                }

                if !already_live {
                    let proxy = self.socks5_proxy();
                    let child = spawn_chromium(port, &profile_dir, display, proxy.as_deref())?;
                    let duplicate_child = {
                        let mut map = self.instances.lock().await;
                        if map.contains_key(bot_id) {
                            // Another concurrent caller beat us to inserting a live instance;
                            // terminate only our duplicate child without sweeping the slot profile.
                            Some(child)
                        } else {
                            map.insert(
                                bot_id.to_owned(),
                                BrowserInstance {
                                    debug_port: port,
                                    profile_dir: profile_dir.clone(),
                                    profile_mode,
                                    child: Some(child),
                                    cdp: None,
                                    external_ws_url: None,
                                    last_activity_at: Instant::now(),
                                },
                            );
                            None
                        }
                    };
                    if let Some(mut dup) = duplicate_child {
                        let _ = tokio::task::spawn_blocking(move || {
                            kill_child_process_group(&mut dup);
                        })
                        .await;
                    }
                }
            }
        }

        let ws_url = if let Some(u) = pre_existing_ws {
            u
        } else {
            let deadline = Instant::now() + Duration::from_secs(12);
            loop {
                match discover_page_debugger_ws_url(&http_base).await {
                    Ok(u) => break u,
                    Err(e) => {
                        if Instant::now() >= deadline {
                            return Err(CoreError::unavailable("cdp_discovery_timeout", e));
                        }
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                }
            }
        };

        let client = Arc::new(
            NativeCdpClient::connect(&ws_url)
                .await
                .map_err(|e| CoreError::unavailable("cdp_connect_failed", e))?,
        );
        // Enable Page & Runtime domains for reliable navigation & JS evaluation.
        let _ = client
            .send_command("Page.enable", serde_json::json!({}))
            .await;
        let _ = client
            .send_command("Runtime.enable", serde_json::json!({}))
            .await;

        let mut map = self.instances.lock().await;
        if let Some(inst) = map.get_mut(bot_id) {
            inst.cdp = Some(Arc::clone(&client));
            inst.last_activity_at = Instant::now();
        }
        info!(bot_id, debug_port = port, ws_url = %ws_url, "Connected native WebSocket CDP to Chromium");
        Ok((client, true))
    }

    pub async fn status(&self) -> Vec<BrowserInstanceStatus> {
        let mut map = self.instances.lock().await;
        map.iter_mut()
            .map(|(bot_id, inst)| {
                let running = if inst.external_ws_url.is_some() {
                    true
                } else {
                    match inst.child.as_mut() {
                        Some(c) => match c.try_wait() {
                            Ok(Some(_)) => {
                                inst.child = None;
                                false
                            }
                            Ok(None) => true,
                            Err(_) => false,
                        },
                        None => false,
                    }
                };
                let pid = inst.child.as_ref().map(|c| c.id());
                BrowserInstanceStatus {
                    bot_id: bot_id.clone(),
                    debug_port: inst.debug_port,
                    profile_dir: inst.profile_dir.display().to_string(),
                    running,
                    pid,
                    cdp_connected: inst.cdp.is_some(),
                }
            })
            .collect()
    }

    pub async fn stop_bot(&self, bot_id: &str) -> bool {
        let removed = self.instances.lock().await.remove(bot_id);
        if let Some(mut inst) = removed {
            let _ = tokio::task::spawn_blocking(move || inst.stop()).await;
            true
        } else {
            false
        }
    }

    pub async fn stop_all(&self) {
        let taken: Vec<BrowserInstance> = {
            let mut map = self.instances.lock().await;
            std::mem::take(&mut *map).into_values().collect()
        };
        if !taken.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for mut inst in taken {
                    inst.stop();
                }
            })
            .await;
        }
    }

    /// Reap managed Chromium instances that have been idle longer than `idle_ttl`, skipping any
    /// bots currently protected by an active human VNC viewer or takeover lease.
    /// Drops the async mutex before stopping child processes on the blocking pool.
    pub async fn reap_idle_instances(
        &self,
        idle_ttl: Duration,
        protected_bot_ids: &BTreeSet<String>,
    ) -> Vec<String> {
        if idle_ttl.is_zero() {
            return Vec::new();
        }
        let now = Instant::now();
        let to_stop: Vec<(String, u64, BrowserInstance)> = {
            let mut map = self.instances.lock().await;
            let expired: Vec<String> = map
                .iter()
                .filter(|(bot_id, inst)| {
                    !protected_bot_ids.contains(*bot_id)
                        && now.saturating_duration_since(inst.last_activity_at) >= idle_ttl
                })
                .map(|(bot_id, _)| bot_id.clone())
                .collect();
            let mut removed = Vec::with_capacity(expired.len());
            for bot_id in expired {
                if let Some(inst) = map.remove(&bot_id) {
                    let idle_secs = now
                        .saturating_duration_since(inst.last_activity_at)
                        .as_secs();
                    removed.push((bot_id, idle_secs, inst));
                }
            }
            removed
        };

        let reaped: Vec<String> = to_stop.iter().map(|(id, _, _)| id.clone()).collect();
        if !to_stop.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for (bot_id, idle_secs, mut inst) in to_stop {
                    inst.stop();
                    info!(
                        bot_id = %bot_id,
                        idle_secs,
                        "Reaped idle Chromium browser instance"
                    );
                }
            })
            .await;
        }
        reaped
    }

    /// Evict the single least-recently-active managed Chromium instance that is not in
    /// `protected_bot_ids` (used under container memory pressure to shed 250~400 MiB immediately).
    pub async fn evict_lru_instance(&self, protected_bot_ids: &BTreeSet<String>) -> Option<String> {
        let victim: Option<(String, u64, BrowserInstance)> = {
            let mut map = self.instances.lock().await;
            let oldest_key = map
                .iter()
                .filter(|(bot_id, inst)| {
                    !protected_bot_ids.contains(*bot_id) && inst.external_ws_url.is_none()
                })
                .min_by_key(|(_, inst)| inst.last_activity_at)
                .map(|(bot_id, _)| bot_id.clone());
            oldest_key.and_then(|bot_id| {
                map.remove(&bot_id).map(|inst| {
                    let idle_secs = inst.last_activity_at.elapsed().as_secs();
                    (bot_id, idle_secs, inst)
                })
            })
        };

        let (bot_id, idle_secs, mut inst) = victim?;
        let bot_id_ret = bot_id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            inst.stop();
            info!(
                bot_id = %bot_id,
                idle_secs,
                "Evicted LRU Chromium instance due to memory pressure"
            );
        })
        .await;
        Some(bot_id_ret)
    }
}

fn find_chromium_binary() -> Option<String> {
    if let Ok(explicit) = std::env::var("BOTSEAT_CHROMIUM_BIN")
        && !explicit.trim().is_empty()
        && Path::new(explicit.trim()).is_file()
    {
        return Some(explicit.trim().to_owned());
    }
    for candidate in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/google-chrome",
    ] {
        if binary_exists(candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn spawn_chromium(
    debug_port: u16,
    profile_dir: &Path,
    x_disp: Option<&str>,
    socks5_proxy: Option<&str>,
) -> Result<Child, CoreError> {
    let bin = find_chromium_binary().ok_or_else(|| {
        CoreError::unavailable(
            "chromium_not_installed",
            "Chromium binary not found on PATH (checked chromium, chromium-browser, google-chrome)",
        )
    })?;

    std::fs::create_dir_all(profile_dir).map_err(|e| {
        CoreError::unavailable(
            "browser_profile_dir_failed",
            format!(
                "Failed to create Chromium profile dir '{}': {e}",
                profile_dir.display()
            ),
        )
    })?;

    for lock_name in ["SingletonCookie", "SingletonLock", "SingletonSocket"] {
        let _ = std::fs::remove_file(profile_dir.join(lock_name));
    }

    let mut args = chromium_launch_args_with_proxy(debug_port, profile_dir, socks5_proxy);
    args.extend([
        "--no-sandbox".to_owned(),
        "--test-type".to_owned(),
        "--disable-dev-shm-usage".to_owned(),
        "--disk-cache-size=134217728".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--disable-default-apps".to_owned(),
        "--password-store=basic".to_owned(),
        "--hide-crash-restore-bubble".to_owned(),
        "--disable-session-crashed-bubble".to_owned(),
        "--disable-features=Translate".to_owned(),
        "--disable-gpu".to_owned(),
        "--disable-software-rasterizer".to_owned(),
        "--window-position=0,0".to_owned(),
        "--window-size=1280,800".to_owned(),
    ]);
    if x_disp.is_none() {
        args.push("--headless=new".to_owned());
    }
    args.push("about:blank".to_owned());

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(disp) = x_disp {
        cmd.env("DISPLAY", disp);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setpgid(0, 0);
                Ok(())
            });
        }
    }

    let child = cmd.spawn().map_err(|e| {
        warn!(binary = %bin, debug_port, error = %e, "Failed to spawn Chromium");
        CoreError::unavailable(
            "chromium_spawn_failed",
            format!("Failed to launch Chromium ('{bin}') on port {debug_port}: {e}"),
        )
    })?;
    info!(
        binary = %bin,
        pid = child.id(),
        debug_port,
        x11_display = ?x_disp,
        "Spawned Chromium for native CDP control"
    );
    Ok(child)
}
