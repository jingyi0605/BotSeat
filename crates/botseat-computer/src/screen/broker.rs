//! Multi-slot virtual screen broker (`DISPLAY 100+slot`, `RFB 5900+slot`, `WS 6200+slot`,
//! `CDP 9300+slot`) with lazy slot allocation, real `Xvfb + openbox + x11vnc` process orchestration,
//! pure-Rust RFB TCP ↔ WebSocket bridge, cgroup v2 `desktops/<botId>` attachment, and 48-bit
//! base64url VNC passwords (`FP-051`, `FP-052`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::CoreError;
use botseat_core::network_policy::ComputerDisplayConfig;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::browser::BrowserProfileMode;
use crate::init::cgroup::prepare_desktop_slot_cgroup;
use crate::screen::control_store::{ComputerControlStore, ControlSessionView};

pub const MAX_SCREENS: u16 = 100;
pub const DISPLAY_BASE: u16 = 100;
pub const RFB_PORT_BASE: u16 = 5900;
pub const VIEWER_PORT_BASE: u16 = 6200;
pub const BROWSER_DEBUG_PORT_BASE: u16 = 9300;
pub const DEFAULT_SLOT_MEMORY_MAX_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenSession {
    pub bot_id: String,
    pub slot: u16,
    pub display: String,
    pub rfb_port: u16,
    pub viewer_port: u16,
    pub browser_debug_port: u16,
    pub viewer_password: String,
    pub width: u32,
    pub height: u32,
    pub browser_profile_mode: BrowserProfileMode,
    pub browser_profile_dir: String,
    pub agent_paused: bool,
    pub live_x11: bool,
    pub rfb_ws_bridge_active: bool,
    pub control_session: ControlSessionView,
}

const DESKTOP_CONFIG_ROOT: &str = "/usr/share/botseat-desktop/config";

struct DesktopProcesses {
    xvfb: Option<Child>,
    dbus: Option<Child>,
    session_daemons: Vec<Child>,
    x11vnc: Option<Child>,
    vnc_passwd_file: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
    ws_bridge_cancel: Option<CancellationToken>,
    rfb_ws_bridge_active: bool,
    live_x11: bool,
}

impl DesktopProcesses {
    fn stop(&mut self) {
        if let Some(tok) = self.ws_bridge_cancel.take() {
            tok.cancel();
        }
        self.rfb_ws_bridge_active = false;
        self.live_x11 = false;
        if let Some(mut child) = self.x11vnc.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for mut child in self.session_daemons.drain(..).rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for proc_opt in [&mut self.dbus, &mut self.xvfb] {
            if let Some(mut child) = proc_opt.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(pw_path) = self.vnc_passwd_file.take() {
            let _ = std::fs::remove_file(pw_path);
        }
        if let Some(rt_dir) = self.runtime_dir.take() {
            let _ = std::fs::remove_dir_all(rt_dir);
        }
    }
}

impl Drop for DesktopProcesses {
    fn drop(&mut self) {
        self.stop();
    }
}

struct SlotEntry {
    slot: u16,
    viewer_password: String,
    width: u32,
    height: u32,
    browser_profile_mode: BrowserProfileMode,
    browser_profile_dir: PathBuf,
    agent_paused: bool,
    processes: DesktopProcesses,
}

pub struct ScreenBroker {
    control_store: Arc<ComputerControlStore>,
    slots: Mutex<BTreeMap<String, SlotEntry>>,
    used_slots: Mutex<BTreeSet<u16>>,
    desktops_cgroup_dir: PathBuf,
    slot_memory_max_bytes: u64,
    spawn_real_desktop: bool,
    viewer_public_port_base: u16,
}

impl ScreenBroker {
    pub fn new(control_store: Arc<ComputerControlStore>) -> Self {
        let desktops_cgroup_dir = std::env::var("BOTSEAT_CGROUP_ROOT")
            .map(|r| PathBuf::from(r).join("desktops"))
            .unwrap_or_else(|_| PathBuf::from("/sys/fs/cgroup/desktops"));
        let slot_memory_max_bytes = std::env::var("BOTSEAT_DESKTOP_SLOT_MEMORY_MAX_BYTES")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(DEFAULT_SLOT_MEMORY_MAX_BYTES);
        let spawn_real_desktop = match std::env::var("BOTSEAT_DESKTOP_PROCESS_MODE") {
            Ok(v) if v.eq_ignore_ascii_case("disabled") || v == "0" => false,
            Ok(v) if v.eq_ignore_ascii_case("real") || v == "1" => true,
            _ => binary_exists("Xvfb"),
        };
        let viewer_public_port_base = std::env::var("BOTSEAT_VIEWER_PUBLIC_PORT_BASE")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(VIEWER_PORT_BASE);

        Self {
            control_store,
            slots: Mutex::new(BTreeMap::new()),
            used_slots: Mutex::new(BTreeSet::new()),
            desktops_cgroup_dir,
            slot_memory_max_bytes,
            spawn_real_desktop,
            viewer_public_port_base,
        }
    }

    pub fn with_viewer_public_port_base(mut self, base: u16) -> Self {
        if base > 0 {
            self.viewer_public_port_base = base;
        }
        self
    }

    pub fn control_store(&self) -> &Arc<ComputerControlStore> {
        &self.control_store
    }

    /// Lazily allocate or retrieve a virtual screen slot for `bot_id`.
    pub fn ensure_screen(
        &self,
        bot_id: &str,
        display_cfg: ComputerDisplayConfig,
        browser_profile_mode: BrowserProfileMode,
        desktop_required: bool,
    ) -> Result<ScreenSession, CoreError> {
        if !desktop_required {
            return Err(CoreError::conflict(
                "desktop_not_required",
                "Screen session cannot be allocated when X-BotSeat-Desktop-Required=false",
            ));
        }

        let mut slots = self.slots.lock().expect("screen slots mutex poisoned");
        if let Some(existing) = slots.get(bot_id) {
            if existing.browser_profile_mode != browser_profile_mode {
                return Err(CoreError::conflict(
                    "browser_profile_mode_mismatch",
                    format!(
                        "Screen for bot '{}' is already running in '{}' mode; refusing '{}'",
                        bot_id,
                        existing.browser_profile_mode.as_str(),
                        browser_profile_mode.as_str()
                    ),
                ));
            }
            return Ok(self.to_session(bot_id, existing));
        }

        let mut used = self.used_slots.lock().expect("used_slots mutex poisoned");
        let slot = (0..MAX_SCREENS)
            .find(|s| !used.contains(s))
            .ok_or_else(|| {
                CoreError::unavailable(
                    "screen_slots_exhausted",
                    format!("All {MAX_SCREENS} virtual desktop slots are currently in use"),
                )
            })?;
        used.insert(slot);

        let viewer_password = generate_vnc_password_8char();
        let browser_profile_dir =
            resolve_slot_browser_profile_dir(bot_id, slot, browser_profile_mode);
        let processes = if self.spawn_real_desktop {
            match self.launch_real_desktop_stack(
                bot_id,
                slot,
                display_cfg.width,
                display_cfg.height,
                &browser_profile_dir,
                &viewer_password,
            ) {
                Ok(p) => p,
                Err(e) => {
                    used.remove(&slot);
                    return Err(e);
                }
            }
        } else {
            DesktopProcesses {
                xvfb: None,
                dbus: None,
                session_daemons: Vec::new(),
                x11vnc: None,
                vnc_passwd_file: None,
                runtime_dir: None,
                ws_bridge_cancel: None,
                rfb_ws_bridge_active: false,
                live_x11: false,
            }
        };

        let entry = SlotEntry {
            slot,
            viewer_password,
            width: display_cfg.width,
            height: display_cfg.height,
            browser_profile_mode,
            browser_profile_dir,
            agent_paused: false,
            processes,
        };
        let view = self.to_session(bot_id, &entry);
        slots.insert(bot_id.to_owned(), entry);
        Ok(view)
    }

    fn launch_real_desktop_stack(
        &self,
        bot_id: &str,
        slot: u16,
        width: u32,
        height: u32,
        browser_profile_dir: &Path,
        viewer_password: &str,
    ) -> Result<DesktopProcesses, CoreError> {
        let display_num = DISPLAY_BASE + slot;
        let x_disp = format!(":{display_num}");
        let rfb_port = RFB_PORT_BASE + slot;
        let viewer_port = VIEWER_PORT_BASE + slot;

        // Attempt cgroup v2 `desktops/<bot_id>` preparation; degrade gracefully if container
        // does not delegate cgroup write permission to this user.
        let prepared_cgroup = match prepare_desktop_slot_cgroup(
            &self.desktops_cgroup_dir,
            bot_id,
            self.slot_memory_max_bytes,
        ) {
            Ok(cg) => {
                info!(
                    bot_id,
                    cgroup = %cg.dir.display(),
                    memory_max = cg.memory_max_bytes,
                    "Prepared desktop slot cgroup v2"
                );
                Some(cg)
            }
            Err(err) => {
                warn!(
                    bot_id,
                    desktops_dir = %self.desktops_cgroup_dir.display(),
                    error = %err,
                    "Desktop cgroup v2 unavailable or not writable; gracefully degrading without per-slot cgroup attachment"
                );
                None
            }
        };

        // 1. Launch Xvfb
        let mut xvfb_cmd = Command::new("Xvfb");
        xvfb_cmd
            .arg(&x_disp)
            .args([
                "-screen",
                "0",
                &format!("{width}x{height}x24"),
                "-ac",
                "+extension",
                "RANDR",
                "-nolisten",
                "tcp",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        attach_cgroup_pre_exec(&mut xvfb_cmd, prepared_cgroup.as_ref());

        let mut xvfb = xvfb_cmd.spawn().map_err(|e| {
            CoreError::unavailable(
                "xvfb_spawn_failed",
                format!("Failed to launch Xvfb on {x_disp}: {e}"),
            )
        })?;

        let x11_sock = PathBuf::from(format!("/tmp/.X11-unix/X{display_num}"));
        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while !x11_sock.exists() && Instant::now() < ready_deadline {
            if let Ok(Some(status)) = xvfb.try_wait() {
                return Err(CoreError::unavailable(
                    "xvfb_exited_early",
                    format!("Xvfb on {x_disp} exited immediately with {status}"),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !x11_sock.exists() {
            let _ = xvfb.kill();
            let _ = xvfb.wait();
            return Err(CoreError::unavailable(
                "xvfb_not_ready",
                format!("Timed out waiting for X11 socket {}", x11_sock.display()),
            ));
        }

        // Prepare isolated per-slot runtime directory with XFCE4 desktop config, cache, and data.
        let runtime_dir = PathBuf::from(format!("/tmp/botseat-screen-{slot}"));
        let _ = std::fs::remove_dir_all(&runtime_dir);
        let config_dir = runtime_dir.join("config");
        let cache_dir = runtime_dir.join("cache");
        let data_dir = runtime_dir.join("data");
        let _ = std::fs::create_dir_all(&config_dir);
        let _ = std::fs::create_dir_all(&cache_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        let src_cfg = Path::new(DESKTOP_CONFIG_ROOT);
        if src_cfg.is_dir()
            && let Err(e) = copy_dir_recursive(src_cfg, &config_dir)
        {
            warn!(bot_id, error = %e, "Failed copying desktop config tree; continuing with defaults");
        }
        let bus_path = runtime_dir.join("bus");
        let bus_addr = format!("unix:path={}", bus_path.display());
        let workspace_cwd = std::env::var("BOTSEAT_WORKSPACE_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/workspace".to_owned());
        let _ = std::fs::create_dir_all(browser_profile_dir);
        for lock_name in ["SingletonCookie", "SingletonLock", "SingletonSocket"] {
            let _ = std::fs::remove_file(browser_profile_dir.join(lock_name));
        }
        let browser_debug_port = BROWSER_DEBUG_PORT_BASE + slot;

        let desktop_env: Vec<(&str, String)> = vec![
            ("DISPLAY", x_disp.clone()),
            ("BOTSEAT_DESKTOP_ID", bot_id.to_owned()),
            ("XDG_RUNTIME_DIR", runtime_dir.display().to_string()),
            ("DBUS_SESSION_BUS_ADDRESS", bus_addr.clone()),
            ("XDG_CONFIG_HOME", config_dir.display().to_string()),
            ("XDG_CACHE_HOME", cache_dir.display().to_string()),
            ("XDG_DATA_HOME", data_dir.display().to_string()),
            ("XDG_CURRENT_DESKTOP", "XFCE".to_owned()),
            ("XDG_SESSION_DESKTOP", "xfce".to_owned()),
            ("DESKTOP_SESSION", "xfce".to_owned()),
            ("XDG_SESSION_TYPE", "x11".to_owned()),
            ("GDK_BACKEND", "x11".to_owned()),
            ("GTK_THEME", "Adwaita".to_owned()),
            ("BOTSEAT_SCREEN_CWD", workspace_cwd.clone()),
            (
                "BOTSEAT_BROWSER_PROFILE",
                browser_profile_dir.display().to_string(),
            ),
            ("BOTSEAT_BROWSER_DEBUG_PORT", browser_debug_port.to_string()),
        ];

        // 2. Launch per-slot D-Bus session daemon + XFCE4 desktop stack (wallpaper, WM, panel).
        //    Gracefully falls back to openbox if XFCE4 binaries are absent.
        let mut dbus: Option<Child> = None;
        let mut session_daemons: Vec<Child> = Vec::new();
        let has_xfce = binary_exists("dbus-daemon")
            && binary_exists("xfwm4")
            && binary_exists("xfdesktop")
            && binary_exists("xfce4-panel");

        if has_xfce {
            let mut dbus_cmd = Command::new("dbus-daemon");
            dbus_cmd
                .args([
                    "--session",
                    &format!("--address={bus_addr}"),
                    "--nofork",
                    "--nopidfile",
                ])
                .envs(desktop_env.iter().map(|(k, v)| (*k, v.as_str())))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            attach_cgroup_pre_exec(&mut dbus_cmd, prepared_cgroup.as_ref());
            match dbus_cmd.spawn() {
                Ok(child) => {
                    let bus_deadline = Instant::now() + Duration::from_secs(3);
                    while !bus_path.exists() && Instant::now() < bus_deadline {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    dbus = Some(child);
                }
                Err(e) => {
                    warn!(bot_id, error = %e, "Failed to spawn dbus-daemon for desktop slot");
                }
            }
        }

        if binary_exists("xsetroot") {
            let _ = Command::new("xsetroot")
                .args(["-solid", "#242629"])
                .envs(desktop_env.iter().map(|(k, v)| (*k, v.as_str())))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }

        if has_xfce && bus_path.exists() {
            if binary_exists("xfsettingsd") {
                let mut cmd = Command::new("xfsettingsd");
                cmd.arg("--replace")
                    .envs(desktop_env.iter().map(|(k, v)| (*k, v.as_str())))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                attach_cgroup_pre_exec(&mut cmd, prepared_cgroup.as_ref());
                if let Ok(c) = cmd.spawn() {
                    session_daemons.push(c);
                }
            }
            let mut wm_cmd = Command::new("xfwm4");
            wm_cmd
                .args(["--replace", "--compositor=on"])
                .envs(desktop_env.iter().map(|(k, v)| (*k, v.as_str())))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            attach_cgroup_pre_exec(&mut wm_cmd, prepared_cgroup.as_ref());
            match wm_cmd.spawn() {
                Ok(c) => session_daemons.push(c),
                Err(e) => warn!(bot_id, error = %e, "Failed to spawn xfwm4"),
            }
            std::thread::sleep(Duration::from_millis(350));

            for (bin, args) in [
                ("xfdesktop", &["--disable-wm-check"][..]),
                ("xfce4-panel", &["--disable-wm-check"][..]),
            ] {
                let mut cmd = Command::new(bin);
                cmd.args(args)
                    .envs(desktop_env.iter().map(|(k, v)| (*k, v.as_str())))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                attach_cgroup_pre_exec(&mut cmd, prepared_cgroup.as_ref());
                match cmd.spawn() {
                    Ok(c) => session_daemons.push(c),
                    Err(e) => {
                        warn!(bot_id, bin, error = %e, "Failed to spawn XFCE desktop service")
                    }
                }
            }
        } else if binary_exists("openbox") {
            let mut ob_cmd = Command::new("openbox");
            ob_cmd
                .envs(desktop_env.iter().map(|(k, v)| (*k, v.as_str())))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            attach_cgroup_pre_exec(&mut ob_cmd, prepared_cgroup.as_ref());
            match ob_cmd.spawn() {
                Ok(child) => session_daemons.push(child),
                Err(e) => {
                    warn!(bot_id, x11_display = %x_disp, error = %e, "Failed to spawn openbox; continuing with bare Xvfb");
                }
            }
        }

        // 3. Launch x11vnc listening strictly on 127.0.0.1:(5900+slot) using a 0600 temp
        //    `-passwdfile` so the VNC password is NEVER exposed in `ps` argv (`P2-5`).
        let mut vnc_passwd_file: Option<PathBuf> = None;
        let x11vnc = if binary_exists("x11vnc") {
            let pw_path = write_vnc_passwd_file_0600(slot, viewer_password)?;
            vnc_passwd_file = Some(pw_path.clone());
            let mut vnc_cmd = Command::new("x11vnc");
            vnc_cmd
                .args([
                    "-display",
                    &x_disp,
                    "-rfbport",
                    &rfb_port.to_string(),
                    "-listen",
                    "127.0.0.1",
                    "-forever",
                    "-shared",
                    "-noxdamage",
                    "-nonap",
                    "-wait",
                    "10",
                    "-defer",
                    "10",
                    "-repeat",
                    "-quiet",
                    "-passwdfile",
                ])
                .arg(&pw_path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            attach_cgroup_pre_exec(&mut vnc_cmd, prepared_cgroup.as_ref());

            let mut child = vnc_cmd.spawn().map_err(|e| {
                let _ = std::fs::remove_file(&pw_path);
                let _ = xvfb.kill();
                let _ = xvfb.wait();
                CoreError::unavailable(
                    "x11vnc_spawn_failed",
                    format!("Failed to launch x11vnc on 127.0.0.1:{rfb_port}: {e}"),
                )
            })?;

            // Wait for 127.0.0.1:rfb_port to accept connections
            let vnc_deadline = Instant::now() + Duration::from_secs(5);
            let target = SocketAddr::from(([127, 0, 0, 1], rfb_port));
            let mut vnc_ready = false;
            while Instant::now() < vnc_deadline {
                if std::net::TcpStream::connect_timeout(&target, Duration::from_millis(100)).is_ok()
                {
                    vnc_ready = true;
                    break;
                }
                if let Ok(Some(status)) = child.try_wait() {
                    let _ = std::fs::remove_file(&pw_path);
                    let _ = xvfb.kill();
                    let _ = xvfb.wait();
                    return Err(CoreError::unavailable(
                        "x11vnc_exited_early",
                        format!("x11vnc exited early with {status}"),
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !vnc_ready {
                warn!(
                    bot_id,
                    rfb_port, "x11vnc did not open TCP port within 5s; keeping process alive"
                );
            }
            Some(child)
        } else {
            None
        };

        // Wait briefly for XFCE panel + first painted non-black desktop frame (matching OutcomeGo).
        if has_xfce && binary_exists("xdotool") && binary_exists("import") {
            let paint_deadline = Instant::now() + Duration::from_secs(6);
            while Instant::now() < paint_deadline {
                let panel_ok = Command::new("xdotool")
                    .args(["search", "--onlyvisible", "--class", "xfce4-panel"])
                    .env("DISPLAY", &x_disp)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if panel_ok
                    && let Ok(out) = Command::new("import")
                        .args([
                            "-display",
                            &x_disp,
                            "-window",
                            "root",
                            "-format",
                            "%[fx:mean]",
                            "info:",
                        ])
                        .stdin(Stdio::null())
                        .stderr(Stdio::null())
                        .output()
                    && out.status.success()
                {
                    let mean_str = String::from_utf8_lossy(&out.stdout);
                    if mean_str
                        .trim()
                        .parse::<f64>()
                        .is_ok_and(|m| m.is_finite() && m > 0.0)
                    {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }

        // 4. Spawn pure-Rust RFB TCP <-> WebSocket bridge on 0.0.0.0:(6200+slot)
        let mut ws_bridge_cancel = None;
        let mut rfb_ws_bridge_active = false;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let cancel = CancellationToken::new();
            let cancel_clone = cancel.clone();
            let listen_addr = SocketAddr::from(([0, 0, 0, 0], viewer_port));
            let rfb_target = SocketAddr::from(([127, 0, 0, 1], rfb_port));
            let bot_owned = bot_id.to_owned();
            handle.spawn(async move {
                if let Err(err) =
                    run_rfb_ws_bridge_server(listen_addr, rfb_target, cancel_clone).await
                {
                    warn!(
                        bot_id = %bot_owned,
                        %listen_addr,
                        %rfb_target,
                        error = %err,
                        "RFB TCP<->WS bridge exited with error"
                    );
                }
            });
            ws_bridge_cancel = Some(cancel);
            rfb_ws_bridge_active = true;
        }

        info!(
            bot_id,
            slot,
            x11_display = %x_disp,
            rfb_port,
            viewer_port,
            rfb_ws_bridge_active,
            "Virtual desktop stack ready"
        );

        Ok(DesktopProcesses {
            xvfb: Some(xvfb),
            dbus,
            session_daemons,
            x11vnc,
            vnc_passwd_file,
            runtime_dir: Some(runtime_dir),
            ws_bridge_cancel,
            rfb_ws_bridge_active,
            live_x11: true,
        })
    }

    pub fn get_screen(&self, bot_id: &str) -> Option<ScreenSession> {
        let slots = self.slots.lock().expect("screen slots mutex poisoned");
        slots.get(bot_id).map(|e| self.to_session(bot_id, e))
    }

    pub fn has_live_x11(&self, bot_id: &str) -> bool {
        self.slots
            .lock()
            .expect("screen slots mutex poisoned")
            .get(bot_id)
            .is_some_and(|e| e.processes.live_x11)
    }

    pub fn set_paused(&self, bot_id: &str, paused: bool) -> Option<ScreenSession> {
        let mut slots = self.slots.lock().expect("screen slots mutex poisoned");
        if let Some(entry) = slots.get_mut(bot_id) {
            entry.agent_paused = paused;
            return Some(self.to_session(bot_id, entry));
        }
        None
    }

    pub fn is_agent_paused(&self, bot_id: &str) -> bool {
        self.slots
            .lock()
            .expect("screen slots mutex poisoned")
            .get(bot_id)
            .is_some_and(|e| e.agent_paused)
    }

    pub fn destroy_screen(&self, bot_id: &str) -> bool {
        let removed = self
            .slots
            .lock()
            .expect("screen slots mutex poisoned")
            .remove(bot_id);
        if let Some(mut entry) = removed {
            entry.processes.stop();
            self.used_slots
                .lock()
                .expect("used_slots mutex poisoned")
                .remove(&entry.slot);
            let _ = self.control_store.force_clear(bot_id);
            true
        } else {
            false
        }
    }

    /// Release all screens matching `bot_ids` (or all active screens if `None`), returning released bot IDs.
    pub fn release_screens(&self, bot_ids: Option<&[String]>) -> Vec<String> {
        let targets: Vec<String> = {
            let slots = self.slots.lock().expect("screen slots mutex poisoned");
            slots
                .keys()
                .filter(|k| bot_ids.is_none_or(|ids| ids.iter().any(|id| id == *k)))
                .cloned()
                .collect()
        };
        let mut released = Vec::new();
        for bot_id in targets {
            if self.destroy_screen(&bot_id) {
                released.push(bot_id);
            }
        }
        released
    }

    pub fn active_screen_count(&self) -> usize {
        self.slots
            .lock()
            .expect("screen slots mutex poisoned")
            .len()
    }

    fn to_session(&self, bot_id: &str, entry: &SlotEntry) -> ScreenSession {
        ScreenSession {
            bot_id: bot_id.to_owned(),
            slot: entry.slot,
            display: format!(":{}", DISPLAY_BASE + entry.slot),
            rfb_port: RFB_PORT_BASE + entry.slot,
            viewer_port: self.viewer_public_port_base.saturating_add(entry.slot),
            browser_debug_port: BROWSER_DEBUG_PORT_BASE + entry.slot,
            viewer_password: entry.viewer_password.clone(),
            width: entry.width,
            height: entry.height,
            browser_profile_mode: entry.browser_profile_mode,
            browser_profile_dir: entry.browser_profile_dir.display().to_string(),
            agent_paused: entry.agent_paused,
            live_x11: entry.processes.live_x11,
            rfb_ws_bridge_active: entry.processes.rfb_ws_bridge_active,
            control_session: self.control_store.current_session(bot_id),
        }
    }
}

/// Resolve each desktop slot's dedicated Chromium `user-data-dir` (matching `OutcomeGo`'s
/// `chrome-profile` / `chrome-profile-{slot+1}` architecture so two live Chromium processes NEVER
/// contend on the same SQLite/LevelDB profile lock).
pub fn resolve_slot_browser_profile_dir(
    bot_id: &str,
    slot: u16,
    mode: BrowserProfileMode,
) -> PathBuf {
    let state_root = std::env::var("BOTSEAT_COMPUTER_STATE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/box/.botseat"));
    match mode {
        BrowserProfileMode::Isolated => state_root
            .join("chrome-profiles")
            .join("isolated")
            .join(bot_id),
        BrowserProfileMode::Shared => {
            if slot == 0 {
                state_root.join("chrome-profiles").join("shared")
            } else {
                state_root
                    .join("chrome-profiles")
                    .join(format!("shared-{}", slot + 1))
            }
        }
    }
}

/// Pure-Rust RFB TCP <-> WebSocket bridge listening on `listen_addr` and forwarding
/// every WebSocket Binary message bidirectionally to raw TCP `rfb_target` (`127.0.0.1:5900+slot`).
pub async fn run_rfb_ws_bridge_server(
    listen_addr: SocketAddr,
    rfb_target: SocketAddr,
    cancel: CancellationToken,
) -> Result<(), String> {
    let listener = TcpListener::bind(listen_addr)
        .await
        .map_err(|e| format!("Failed to bind RFB WS bridge on {listen_addr}: {e}"))?;
    run_rfb_ws_bridge_listener(listener, rfb_target, cancel).await
}

/// Accept loop for an already-bound `TcpListener` (also used directly in unit tests with port `0`).
pub async fn run_rfb_ws_bridge_listener(
    listener: TcpListener,
    rfb_target: SocketAddr,
    cancel: CancellationToken,
) -> Result<(), String> {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                break;
            }
            accepted = listener.accept() => {
                let (tcp_stream, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(e) => {
                        debug!(error = %e, "RFB WS bridge accept error");
                        continue;
                    }
                };
                let conn_cancel = cancel.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_rfb_ws_client(tcp_stream, rfb_target, conn_cancel).await {
                        debug!(%peer, error = %e, "RFB WS bridge connection closed");
                    }
                });
            }
        }
    }
    Ok(())
}

async fn handle_rfb_ws_client(
    stream: TcpStream,
    rfb_target: SocketAddr,
    cancel: CancellationToken,
) -> Result<(), String> {
    // Echo `binary` or `botseat-vnc` subprotocol if offered by client/proxy.
    let ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
        if let Some(proto_hdr) = req
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
        {
            for candidate in ["botseat-vnc", "binary"] {
                if proto_hdr
                    .split(',')
                    .map(str::trim)
                    .any(|p| p.eq_ignore_ascii_case(candidate))
                {
                    if let Ok(hv) = http::HeaderValue::from_str(candidate) {
                        resp.headers_mut().insert("sec-websocket-protocol", hv);
                    }
                    break;
                }
            }
        }
        Ok(resp)
    })
    .await
    .map_err(|e| format!("WS handshake failed: {e}"))?;

    let rfb_tcp = TcpStream::connect(rfb_target)
        .await
        .map_err(|e| format!("Failed to connect upstream RFB TCP {rfb_target}: {e}"))?;
    let _ = rfb_tcp.set_nodelay(true);

    let (mut ws_sink, mut ws_stream) = ws.split();
    let (mut rfb_read, mut rfb_write) = rfb_tcp.into_split();

    let cancel_r2w = cancel.clone();
    let r2w = tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            tokio::select! {
                _ = cancel_r2w.cancelled() => break,
                res = rfb_read.read(&mut buf) => {
                    match res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if ws_sink.send(WsMsg::Binary(buf[..n].to_vec().into())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let _ = ws_sink.send(WsMsg::Close(None)).await;
    });

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            msg = ws_stream.next() => {
                match msg {
                    Some(Ok(WsMsg::Binary(b))) => {
                        if rfb_write.write_all(&b).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMsg::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }

    let _ = rfb_write.shutdown().await;
    r2w.abort();
    Ok(())
}

#[cfg(unix)]
fn attach_cgroup_pre_exec(
    cmd: &mut Command,
    prepared: Option<&crate::init::cgroup::PreparedDesktopCgroup>,
) {
    use std::os::unix::process::CommandExt;
    if let Some(cg) = prepared {
        let raw_fd = cg.procs_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                // Best-effort inside child; never abort desktop launch if cgroup write fails.
                let _ = crate::init::cgroup::attach_self_to_cgroup_async_signal_safe(raw_fd);
                Ok(())
            });
        }
    }
}

#[cfg(not(unix))]
fn attach_cgroup_pre_exec(
    _cmd: &mut Command,
    _prepared: Option<&crate::init::cgroup::PreparedDesktopCgroup>,
) {
}

pub fn binary_exists(bin: &str) -> bool {
    if Path::new(bin).is_file() {
        return true;
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

/// Write a `0600` temporary password file for `x11vnc -passwdfile` so the VNC password never
/// appears in process command-line arguments (`P2-5`).
fn write_vnc_passwd_file_0600(slot: u16, password: &str) -> Result<PathBuf, CoreError> {
    use std::io::Write as _;

    let path = std::env::temp_dir().join(format!(
        "botseat-x11vnc-slot{slot}-{}.pwd",
        uuid::Uuid::now_v7()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path).map_err(|e| {
        CoreError::unavailable(
            "vnc_passwdfile_failed",
            format!(
                "Failed to create x11vnc passwdfile '{}': {e}",
                path.display()
            ),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    f.write_all(format!("{password}\n").as_bytes())
        .map_err(|e| {
            let _ = std::fs::remove_file(&path);
            CoreError::unavailable(
                "vnc_passwdfile_failed",
                format!(
                    "Failed to write x11vnc passwdfile '{}': {e}",
                    path.display()
                ),
            )
        })?;
    Ok(path)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), dest_path)?;
        }
    }
    Ok(())
}

/// Generate an 8-character base64url VNC password with full 48 bits of CSPRNG entropy (`§2.3`).
pub fn generate_vnc_password_8char() -> String {
    let mut bytes = [0u8; 6];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::connect_async;

    #[tokio::test]
    async fn rfb_ws_bridge_forwards_rfb_38_handshake_bidirectionally() {
        // Fake RFB TCP server
        let rfb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rfb_addr = rfb_listener.local_addr().unwrap();
        let rfb_server = tokio::spawn(async move {
            let (mut sock, _) = rfb_listener.accept().await.unwrap();
            sock.write_all(b"RFB 003.008\n").await.unwrap();
            let mut client_ver = [0u8; 12];
            sock.read_exact(&mut client_ver).await.unwrap();
            assert_eq!(&client_ver, b"RFB 003.008\n");
            sock.write_all(&[0x01, 0x02]).await.unwrap();
        });

        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();
        let cancel = CancellationToken::new();
        let bridge_cancel = cancel.clone();
        tokio::spawn(async move {
            let _ = run_rfb_ws_bridge_listener(ws_listener, rfb_addr, bridge_cancel).await;
        });

        let (mut ws, _) = connect_async(format!("ws://{ws_addr}")).await.unwrap();
        let first = ws.next().await.unwrap().unwrap();
        assert_eq!(first, WsMsg::Binary(b"RFB 003.008\n".to_vec().into()));

        ws.send(WsMsg::Binary(b"RFB 003.008\n".to_vec().into()))
            .await
            .unwrap();
        let sec = ws.next().await.unwrap().unwrap();
        assert_eq!(sec, WsMsg::Binary(vec![0x01, 0x02].into()));

        cancel.cancel();
        rfb_server.await.unwrap();
    }

    #[test]
    fn screen_broker_advertises_configured_public_viewer_port_base() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(ComputerControlStore::open(dir.path()).unwrap());
        let mut broker = ScreenBroker::new(store).with_viewer_public_port_base(6400);
        broker.spawn_real_desktop = false;

        let s0 = broker
            .ensure_screen(
                "bot-a",
                ComputerDisplayConfig::default(),
                BrowserProfileMode::Shared,
                true,
            )
            .unwrap();
        let s1 = broker
            .ensure_screen(
                "bot-b",
                ComputerDisplayConfig::default(),
                BrowserProfileMode::Shared,
                true,
            )
            .unwrap();

        assert_eq!(s0.slot, 0);
        assert_eq!(s0.viewer_port, 6400);
        assert_eq!(s1.slot, 1);
        assert_eq!(s1.viewer_port, 6401);
    }
}
