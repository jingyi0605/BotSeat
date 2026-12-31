use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::deep_link;
use crate::local_deploy::LocalDeployManager;
use crate::prefs::{DesktopPrefsPatch, PrefsStore};
use crate::window::{MAIN_WINDOW_LABEL, focus_main_window};

pub const TRAY_ID: &str = "botseat-main-tray";
/// Maximum wall-clock timeout for tray state refresh (`Spec 012` Req 6.3: `<= 1.5s`).
pub const TRAY_SYNC_TIMEOUT_MS: u64 = 1500;
pub const TRAY_FIRST_HIDE_EVENT: &str = "tray:first-hide-notice";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TrayMode {
    Remote,
    LocalRunning,
    LocalStopped,
    LocalDegraded,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayAutostartInfo {
    pub supported: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuItemSpec {
    pub id: &'static str,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
}

pub struct TrayController {
    is_quitting: AtomicBool,
    refresh_gen: AtomicU64,
    last_mode: Mutex<TrayMode>,
    last_autostart: Mutex<TrayAutostartInfo>,
    /// macOS keeps the tray menu detached from the status item and only attaches it while
    /// presenting on right click; this holds the latest rebuilt menu.
    #[cfg(target_os = "macos")]
    detached_menu: Mutex<Option<tauri::menu::Menu<tauri::Wry>>>,
}

impl Default for TrayController {
    fn default() -> Self {
        Self {
            is_quitting: AtomicBool::new(false),
            refresh_gen: AtomicU64::new(0),
            last_mode: Mutex::new(TrayMode::Remote),
            last_autostart: Mutex::new(TrayAutostartInfo::default()),
            #[cfg(target_os = "macos")]
            detached_menu: Mutex::new(None),
        }
    }
}

impl TrayController {
    pub fn begin_refresh(&self) -> u64 {
        self.refresh_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn is_current_refresh(&self, generation: u64) -> bool {
        self.refresh_gen.load(Ordering::SeqCst) == generation
    }

    pub fn mark_quitting(&self) {
        self.is_quitting.store(true, Ordering::SeqCst);
    }

    pub fn clear_quitting(&self) {
        self.is_quitting.store(false, Ordering::SeqCst);
    }

    pub fn is_quitting(&self) -> bool {
        self.is_quitting.load(Ordering::SeqCst)
    }

    pub fn last_mode(&self) -> TrayMode {
        self.last_mode
            .lock()
            .map(|g| *g)
            .unwrap_or(TrayMode::Remote)
    }

    pub fn set_mode(&self, mode: TrayMode) {
        if let Ok(mut g) = self.last_mode.lock() {
            *g = mode;
        }
    }

    pub fn last_autostart(&self) -> TrayAutostartInfo {
        self.last_autostart.lock().map(|g| *g).unwrap_or_default()
    }

    pub fn set_autostart(&self, info: TrayAutostartInfo) {
        if let Ok(mut g) = self.last_autostart.lock() {
            *g = info;
        }
    }

    #[cfg(target_os = "macos")]
    fn set_detached_menu(&self, menu: tauri::menu::Menu<tauri::Wry>) {
        if let Ok(mut g) = self.detached_menu.lock() {
            *g = Some(menu);
        }
    }

    #[cfg(target_os = "macos")]
    fn detached_menu(&self) -> Option<tauri::menu::Menu<tauri::Wry>> {
        self.detached_menu.lock().ok().and_then(|g| g.clone())
    }
}

/// Parses real Spec 003 `botseat status --json` payload (`stack.state`, `crates/botseat-cli/src/commands/status.rs`).
pub fn parse_stack_state_to_tray_mode(json: Option<&serde_json::Value>) -> TrayMode {
    let state = json
        .and_then(|v| v.get("stack"))
        .and_then(|s| s.get("state"))
        .and_then(|s| s.as_str())
        .unwrap_or("stopped");

    match state {
        "running" | "starting" | "updating" => TrayMode::LocalRunning,
        "unhealthy" => TrayMode::LocalDegraded,
        "not-installed" => TrayMode::Remote,
        _ => TrayMode::LocalStopped,
    }
}

/// Pure deterministic menu layout builder for all tray states, autostart capability, locales,
/// quit behavior (`stop_service_on_quit`), and active operation busy gating (Req 6.3).
pub fn build_tray_menu_spec(
    mode: TrayMode,
    autostart: TrayAutostartInfo,
    locale: &str,
    stop_service_on_quit: bool,
    busy: bool,
) -> Vec<TrayMenuItemSpec> {
    let zh = !locale.eq_ignore_ascii_case("en-US");
    let mut items = vec![TrayMenuItemSpec {
        id: "tray:show",
        label: if zh { "打开 BotSeat" } else { "Open BotSeat" }.to_string(),
        enabled: true,
        separator: false,
    }];

    match mode {
        TrayMode::Remote => {
            items.push(TrayMenuItemSpec {
                id: "tray:status",
                label: if zh {
                    "模式：连接远程服务器"
                } else {
                    "Mode: Remote Server"
                }
                .to_string(),
                enabled: false,
                separator: false,
            });
        }
        TrayMode::LocalRunning | TrayMode::LocalStopped | TrayMode::LocalDegraded => {
            let status_label = match mode {
                TrayMode::LocalRunning => {
                    if zh {
                        "本地服务：运行中"
                    } else {
                        "Local Server: Running"
                    }
                }
                TrayMode::LocalStopped => {
                    if zh {
                        "本地服务：已停止"
                    } else {
                        "Local Server: Stopped"
                    }
                }
                _ => {
                    if zh {
                        "本地服务：异常 / 状态待同步"
                    } else {
                        "Local Server: Degraded"
                    }
                }
            };
            items.push(TrayMenuItemSpec {
                id: "tray:status",
                label: status_label.to_string(),
                enabled: false,
                separator: false,
            });
            items.push(TrayMenuItemSpec {
                id: "tray:local-services",
                label: if zh {
                    "本地服务管理..."
                } else {
                    "Local Services..."
                }
                .to_string(),
                enabled: true,
                separator: false,
            });

            if mode == TrayMode::LocalStopped {
                items.push(TrayMenuItemSpec {
                    id: "tray:start",
                    label: if zh {
                        "启动本地服务"
                    } else {
                        "Start Local Server"
                    }
                    .to_string(),
                    enabled: !busy,
                    separator: false,
                });
            } else {
                items.push(TrayMenuItemSpec {
                    id: "tray:restart",
                    label: if zh {
                        "重启本地服务"
                    } else {
                        "Restart Local Server"
                    }
                    .to_string(),
                    enabled: !busy,
                    separator: false,
                });
                items.push(TrayMenuItemSpec {
                    id: "tray:stop",
                    label: if zh {
                        "停止本地服务"
                    } else {
                        "Stop Local Server"
                    }
                    .to_string(),
                    enabled: !busy,
                    separator: false,
                });
            }

            let autostart_label = if !autostart.supported {
                if zh {
                    "开机自启（由外部 Docker 管理）"
                } else {
                    "Autostart (Managed by External Docker)"
                }
            } else if autostart.enabled {
                if zh {
                    "✓ 开机自动启动本地服务"
                } else {
                    "✓ Start Local Server on Login"
                }
            } else if zh {
                "开机自动启动本地服务"
            } else {
                "Start Local Server on Login"
            };
            items.push(TrayMenuItemSpec {
                id: "tray:toggle-autostart",
                label: autostart_label.to_string(),
                enabled: autostart.supported && !busy,
                separator: false,
            });

            items.push(TrayMenuItemSpec {
                id: "tray:open-logs",
                label: if zh {
                    "查看服务日志..."
                } else {
                    "View Service Logs..."
                }
                .to_string(),
                enabled: true,
                separator: false,
            });
            items.push(TrayMenuItemSpec {
                id: "tray:open-log-dir",
                label: if zh {
                    "打开日志目录"
                } else {
                    "Open Logs Folder"
                }
                .to_string(),
                enabled: true,
                separator: false,
            });
        }
    }

    items.push(TrayMenuItemSpec {
        id: "tray:sep",
        label: String::new(),
        enabled: false,
        separator: true,
    });
    let quit_label = if mode == TrayMode::Remote {
        if zh { "退出 BotSeat" } else { "Quit BotSeat" }
    } else if stop_service_on_quit {
        if zh {
            "退出并停止本地服务"
        } else {
            "Quit & Stop Local Server"
        }
    } else if zh {
        "退出 BotSeat（后台保持服务运行）"
    } else {
        "Quit BotSeat (Keep Server Running)"
    };
    items.push(TrayMenuItemSpec {
        id: "tray:quit",
        label: quit_label.to_string(),
        enabled: true,
        separator: false,
    });

    items
}

fn build_native_tray_menu(
    app: &AppHandle,
    mode: TrayMode,
    autostart: TrayAutostartInfo,
    locale: &str,
    stop_service_on_quit: bool,
    busy: bool,
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut builder = MenuBuilder::new(app);
    for item in build_tray_menu_spec(mode, autostart, locale, stop_service_on_quit, busy) {
        if item.separator {
            let sep = PredefinedMenuItem::separator(app)?;
            builder = builder.item(&sep);
        } else {
            let mi = MenuItemBuilder::with_id(item.id, item.label)
                .enabled(item.enabled)
                .build(app)?;
            builder = builder.item(&mi);
        }
    }
    builder.build()
}

#[cfg(target_os = "macos")]
fn unread_title(count: u32) -> String {
    match count {
        0 => String::new(),
        n => n.to_string(),
    }
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn tray_set_unread_count(
    window: tauri::WebviewWindow,
    count: u32,
) -> crate::error::DesktopResult<()> {
    crate::window::ensure_main_window(&window, "tray_set_unread_count")?;
    if let Some(tray) = window.app_handle().tray_by_id(TRAY_ID) {
        // On macOS None leaves the previous title in place. Clear it explicitly.
        tray.set_title(Some(unread_title(count)))
            .map_err(|err| crate::error::DesktopError::internal(err.to_string()))?;
    }
    Ok(())
}

pub fn init_system_tray(app: &AppHandle) {
    let (locale, stop_on_quit) = app
        .try_state::<PrefsStore>()
        .map(|p| {
            let cfg = p.get();
            (cfg.locale, cfg.stop_service_on_quit)
        })
        .unwrap_or_else(|| ("zh-CN".to_string(), false));
    let (initial_mode, busy) = app
        .try_state::<LocalDeployManager>()
        .map(|m| {
            let mode = if m.load_meta().installed {
                TrayMode::LocalStopped
            } else {
                TrayMode::Remote
            };
            (mode, m.is_busy())
        })
        .unwrap_or((TrayMode::Remote, false));

    if let Some(ctrl) = app.try_state::<TrayController>() {
        ctrl.set_mode(initial_mode);
    }

    let Ok(menu) = build_native_tray_menu(
        app,
        initial_mode,
        TrayAutostartInfo::default(),
        &locale,
        stop_on_quit,
        busy,
    ) else {
        tracing::warn!("Failed to build initial system tray menu");
        return;
    };

    let tooltip = app.config().product_name.as_deref().unwrap_or("BotSeat");

    // Left click always opens the main window; the menu only appears on right click.
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(tooltip)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                focus_main_window(tray.app_handle());
            }
            TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Down,
                ..
            } => {
                #[cfg(target_os = "macos")]
                present_detached_menu(tray);
                // Trigger non-blocking state refresh so external start/stop never goes stale
                schedule_tray_refresh(tray.app_handle().clone());
            }
            _ => {}
        });

    #[cfg(target_os = "macos")]
    {
        // tray-icon 0.24 keeps an attached NSMenu on the status item, and macOS 27 then
        // swallows every click and pops the menu even on left click. Keep the menu detached
        // and attach it only while presenting on right click (same as tray-icon 0.25.1).
        if let Some(ctrl) = app.try_state::<TrayController>() {
            ctrl.set_detached_menu(menu);
        }
        builder = builder
            // BotSeat PlanetMark at 2x. The eyes and ring gap stay transparent under system tinting.
            .icon(tauri::include_image!("icons/menu-bar-template.png"))
            .icon_as_template(true);
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.menu(&menu);
        if let Some(icon) = app.default_window_icon().cloned() {
            builder = builder.icon(icon);
        }
    }

    if let Err(err) = builder.build(app) {
        tracing::warn!("System tray initialization skipped: {err}");
    } else {
        schedule_tray_refresh(app.clone());
    }

    #[cfg(target_os = "windows")]
    install_windows_shutdown_hook(app);
}

/// Applies runtime enterprise tray icon & tooltip (Spec 018 P1).
pub fn apply_branding_tray(
    app: &AppHandle,
    icon_rgba: Option<(Vec<u8>, u32, u32)>,
    tooltip: Option<&str>,
) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Some(tip) = tooltip {
        let _ = tray.set_tooltip(Some(tip));
    }
    if let Some((rgba, w, h)) = icon_rgba {
        let img = tauri::image::Image::new_owned(rgba, w, h);
        let _ = tray.set_icon(Some(img));
        #[cfg(target_os = "macos")]
        {
            let _ = tray.set_icon_as_template(true);
        }
    } else {
        #[cfg(target_os = "macos")]
        {
            let _ = tray.set_icon(Some(tauri::include_image!("icons/menu-bar-template.png")));
            let _ = tray.set_icon_as_template(true);
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some(icon) = app.default_window_icon().cloned() {
                let _ = tray.set_icon(Some(icon));
            }
        }
    }
}

/// Restores the default BotSeat tray icon & tooltip when leaving Enterprise Space.
pub fn reset_branding_tray(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let tooltip = app.config().product_name.as_deref().unwrap_or("BotSeat");
    let _ = tray.set_tooltip(Some(tooltip));
    #[cfg(target_os = "macos")]
    {
        let _ = tray.set_icon(Some(tauri::include_image!("icons/menu-bar-template.png")));
        let _ = tray.set_icon_as_template(true);
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(icon) = app.default_window_icon().cloned() {
            let _ = tray.set_icon(Some(icon));
        }
    }
}

/// Installs a lightweight Windows message hook for `WM_QUERYENDSESSION` / `WM_ENDSESSION`
/// so OS shutdown/logoff/restart immediately sets `is_quitting` and is never blocked by close-to-tray.
#[cfg(target_os = "windows")]
fn install_windows_shutdown_hook(app: &AppHandle) {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, GWLP_WNDPROC, SetWindowLongPtrW, WM_ENDSESSION, WM_QUERYENDSESSION,
        WNDPROC,
    };

    static ORIG_WNDPROC: OnceLock<isize> = OnceLock::new();
    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_QUERYENDSESSION || msg == WM_ENDSESSION {
            if let Some(app) = APP_HANDLE.get() {
                crate::window_state::flush_now(app);
                if let Some(ctrl) = app.try_state::<TrayController>() {
                    ctrl.mark_quitting();
                }
            }
            if msg == WM_QUERYENDSESSION {
                return LRESULT(1);
            }
        }
        let orig = ORIG_WNDPROC.get().copied().unwrap_or(0);
        let prev: WNDPROC = unsafe { std::mem::transmute(orig) };
        unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
    }

    let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    let Ok(hwnd) = main_win.hwnd() else {
        return;
    };
    let _ = APP_HANDLE.set(app.clone());
    let prev = unsafe {
        SetWindowLongPtrW(
            HWND(hwnd.0),
            GWLP_WNDPROC,
            subclass_proc as *const () as isize,
        )
    };
    let _ = ORIG_WNDPROC.set(prev);
}

/// Refreshes tray state asynchronously (status + autostart) without blocking UI interactions.
/// Uses a monotonic generation counter so a slower, stale refresh never overwrites newer state.
pub fn schedule_tray_refresh(app: AppHandle) {
    let generation = app
        .try_state::<TrayController>()
        .map(|c| c.begin_refresh())
        .unwrap_or(0);
    tauri::async_runtime::spawn(async move {
        let (mode, autostart) = detect_tray_state(&app).await;
        if let Some(ctrl) = app.try_state::<TrayController>() {
            if generation != 0 && !ctrl.is_current_refresh(generation) {
                return;
            }
            ctrl.set_mode(mode);
            ctrl.set_autostart(autostart);
        }
        let (locale, stop_on_quit) = app
            .try_state::<PrefsStore>()
            .map(|p| {
                let cfg = p.get();
                (cfg.locale, cfg.stop_service_on_quit)
            })
            .unwrap_or_else(|| ("zh-CN".to_string(), false));
        let busy = app
            .try_state::<LocalDeployManager>()
            .map(|m| m.is_busy())
            .unwrap_or(false);
        if let Ok(menu) = build_native_tray_menu(&app, mode, autostart, &locale, stop_on_quit, busy)
        {
            #[cfg(target_os = "macos")]
            if let Some(ctrl) = app.try_state::<TrayController>() {
                ctrl.set_detached_menu(menu);
            }
            #[cfg(not(target_os = "macos"))]
            if let Some(tray) = app.tray_by_id(TRAY_ID) {
                let _ = tray.set_menu(Some(menu));
            }
        }
    });
}

/// Attaches the cached menu, pops it under the status item, then detaches it again so
/// subsequent left clicks reach the app instead of the system menu tracking.
#[cfg(target_os = "macos")]
fn present_detached_menu(tray: &tauri::tray::TrayIcon) {
    let Some(menu) = tray
        .app_handle()
        .try_state::<TrayController>()
        .and_then(|ctrl| ctrl.detached_menu())
    else {
        return;
    };
    if let Err(err) = tray.set_menu(Some(menu)) {
        tracing::warn!("Failed to attach tray menu: {err}");
        return;
    }
    // `show_menu` runs AppKit menu tracking and returns after the menu closes.
    let _ = tray.with_inner_tray_icon(|inner| {
        inner.show_menu();
        inner.set_menu(None);
        if let (Some(item), Some(mtm)) = (inner.ns_status_item(), objc2::MainThreadMarker::new()) {
            if let Some(button) = item.button(mtm) {
                // tray-icon highlights on right mouse down but only clears on left mouse up.
                button.highlight(false);
            }
        }
    });
}

async fn detect_tray_state(app: &AppHandle) -> (TrayMode, TrayAutostartInfo) {
    let Some(mgr) = app.try_state::<LocalDeployManager>() else {
        return (TrayMode::Remote, TrayAutostartInfo::default());
    };
    let meta = mgr.load_meta();
    if !meta.installed {
        return (TrayMode::Remote, TrayAutostartInfo::default());
    }

    let status_args = ["status".to_string(), "--json".to_string()];
    let autostart_args = [
        "autostart".to_string(),
        "status".to_string(),
        "--json".to_string(),
    ];
    let (status_res, autostart_res) = tokio::join!(
        mgr.run_cli(
            &status_args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_millis(TRAY_SYNC_TIMEOUT_MS),
            None,
            None,
        ),
        mgr.run_cli(
            &autostart_args,
            None,
            Vec::new(),
            HashMap::new(),
            Duration::from_millis(TRAY_SYNC_TIMEOUT_MS),
            None,
            None,
        ),
    );

    let mode = match status_res {
        Ok(res) if res.ok => parse_stack_state_to_tray_mode(res.json.as_ref()),
        Ok(_) => TrayMode::LocalStopped,
        Err(err) if err.code == "CLI_TIMEOUT" => TrayMode::LocalDegraded,
        Err(_) => TrayMode::LocalStopped,
    };

    let autostart = match autostart_res {
        Ok(res) if res.ok => {
            let supported = res
                .json
                .as_ref()
                .and_then(|v| v.get("serviceSupported"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            let enabled = res
                .json
                .as_ref()
                .and_then(|v| v.get("enabled"))
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            TrayAutostartInfo { supported, enabled }
        }
        _ => TrayAutostartInfo::default(),
    };

    (mode, autostart)
}

/// Decides whether closing the main window should hide to tray instead of exiting.
/// Always returns `false` when `is_quitting` is set (OS shutdown, updater restart, explicit Quit).
fn should_hide_main_on_close(is_quitting: bool, local_installed: impl FnOnce() -> bool) -> bool {
    !is_quitting && (cfg!(target_os = "macos") || local_installed())
}

/// Handles `WindowEvent::CloseRequested` on the `main` window cleanly without blocking OS shutdown.
/// Sends a native OS notification on the first close-to-tray so the user actually sees it even though
/// the window is now hidden.
pub fn handle_main_close_requested(app: &AppHandle) -> bool {
    let is_quitting = app
        .try_state::<TrayController>()
        .map(|c| c.is_quitting())
        .unwrap_or(false);
    let local_installed = || {
        app.try_state::<LocalDeployManager>()
            .is_some_and(|m| m.load_meta().installed)
    };

    if !should_hide_main_on_close(is_quitting, local_installed) {
        return false;
    }

    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = win.hide();
    }

    if let Some(prefs) = app.try_state::<PrefsStore>() {
        let current = prefs.get();
        if !current.tray_close_notified {
            let _ = prefs.update(DesktopPrefsPatch {
                tray_close_notified: Some(true),
                ..Default::default()
            });
            let zh = !current.locale.eq_ignore_ascii_case("en-US");
            let title = "BotSeat";
            let body = if zh {
                "BotSeat 已最小化至系统托盘并在后台持续运行，点击托盘图标可随时恢复。"
            } else {
                "BotSeat is running in the system tray. Click the tray icon anytime to restore."
            };
            let _ = app.notification().builder().title(title).body(body).show();
            let _ = app.emit_to(MAIN_WINDOW_LABEL, TRAY_FIRST_HIDE_EVENT, true);
        }
    }
    true
}

fn open_logs_directory(app: &AppHandle) {
    let dir = app
        .try_state::<LocalDeployManager>()
        .map(|m| m.resolved_install_dir().join("logs"))
        .unwrap_or_else(|| std::env::temp_dir().join("botseat-logs"));
    let _ = std::fs::create_dir_all(&dir);
    let dir_str = dir.to_string_lossy().into_owned();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(&dir_str).spawn();
    #[cfg(target_os = "windows")]
    let spawned = std::process::Command::new("explorer.exe")
        .arg(&dir_str)
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(&dir_str).spawn();

    if let Ok(mut child) = spawned {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// Handles tray menu clicks. Returns `true` if the menu ID belonged to the system tray.
pub fn handle_tray_menu_action(app: &AppHandle, id: &str) -> bool {
    if !id.starts_with("tray:") {
        return false;
    }
    match id {
        "tray:show" => {
            focus_main_window(app);
        }
        "tray:local-services" => {
            let _ =
                deep_link::dispatch_deep_link(app, "botseat://app/v1/settings?id=local-services");
        }
        "tray:open-logs" => {
            let _ = deep_link::dispatch_deep_link(
                app,
                "botseat://app/v1/settings?id=local-services&panel=logs",
            );
        }
        "tray:open-log-dir" => {
            open_logs_directory(app);
        }
        "tray:toggle-autostart" => {
            let next_enabled = app
                .try_state::<TrayController>()
                .map(|c| !c.last_autostart().enabled)
                .unwrap_or(true);
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Some(mgr) = app_clone.try_state::<LocalDeployManager>() {
                    if let Ok(_guard) = mgr.try_acquire_mutation_lock() {
                        schedule_tray_refresh(app_clone.clone());
                        let _ = mgr
                            .run_cli(
                                &[
                                    "autostart".into(),
                                    "set".into(),
                                    "--enabled".into(),
                                    if next_enabled { "true" } else { "false" }.into(),
                                    "--json".into(),
                                ],
                                None,
                                Vec::new(),
                                HashMap::new(),
                                Duration::from_secs(30),
                                None,
                                None,
                            )
                            .await;
                    }
                }
                schedule_tray_refresh(app_clone);
            });
        }
        "tray:start" | "tray:stop" | "tray:restart" => {
            let action = id.trim_start_matches("tray:").to_string();
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Some(mgr) = app_clone.try_state::<LocalDeployManager>() {
                    if let Ok(_guard) = mgr.try_acquire_mutation_lock() {
                        schedule_tray_refresh(app_clone.clone());
                        let args = match action.as_str() {
                            "start" => vec!["start".to_string()],
                            "stop" => vec!["stop".to_string()],
                            _ => vec![
                                "restart".to_string(),
                                "--json".to_string(),
                                "--yes".to_string(),
                            ],
                        };
                        let _ = mgr
                            .run_cli(
                                &args,
                                None,
                                Vec::new(),
                                HashMap::new(),
                                Duration::from_secs(120),
                                None,
                                None,
                            )
                            .await;
                    }
                }
                schedule_tray_refresh(app_clone);
            });
        }
        "tray:quit" => {
            crate::window_state::capture_and_flush_now(app);
            if let Some(ctrl) = app.try_state::<TrayController>() {
                ctrl.mark_quitting();
            }
            let stop_on_quit = app
                .try_state::<PrefsStore>()
                .map(|p| p.get().stop_service_on_quit)
                .unwrap_or(false);
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                if stop_on_quit {
                    if let Some(mgr) = app_clone.try_state::<LocalDeployManager>() {
                        if mgr.load_meta().installed {
                            // Align with Compose 60s stop_grace_period + margin
                            let _ = mgr
                                .run_cli(
                                    &["stop".to_string()],
                                    None,
                                    Vec::new(),
                                    HashMap::new(),
                                    Duration::from_secs(70),
                                    None,
                                    None,
                                )
                                .await;
                        }
                    }
                }
                app_clone.exit(0);
            });
        }
        _ => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_cli_stack_state_accurately() {
        assert_eq!(
            parse_stack_state_to_tray_mode(Some(
                &serde_json::json!({"stack": {"state": "running"}})
            )),
            TrayMode::LocalRunning
        );
        assert_eq!(
            parse_stack_state_to_tray_mode(Some(
                &serde_json::json!({"stack": {"state": "stopped"}})
            )),
            TrayMode::LocalStopped
        );
        assert_eq!(
            parse_stack_state_to_tray_mode(Some(
                &serde_json::json!({"stack": {"state": "unhealthy"}})
            )),
            TrayMode::LocalDegraded
        );
        assert_eq!(
            parse_stack_state_to_tray_mode(Some(
                &serde_json::json!({"stack": {"state": "not-installed"}})
            )),
            TrayMode::Remote
        );
        // Unknown / empty payload must NEVER default to LocalRunning!
        assert_eq!(parse_stack_state_to_tray_mode(None), TrayMode::LocalStopped);
    }

    #[test]
    fn builds_complete_menu_specs_with_autostart_and_log_dir() {
        let managed_auto = TrayAutostartInfo {
            supported: true,
            enabled: true,
        };
        let ext_auto = TrayAutostartInfo {
            supported: false,
            enabled: false,
        };

        let running_zh =
            build_tray_menu_spec(TrayMode::LocalRunning, managed_auto, "zh-CN", false, false);
        assert!(
            running_zh
                .iter()
                .any(|i| i.id == "tray:toggle-autostart" && i.enabled)
        );
        assert!(running_zh.iter().any(|i| i.id == "tray:open-log-dir"));
        assert!(
            running_zh
                .iter()
                .any(|i| i.id == "tray:quit" && i.label.contains("保持服务运行"))
        );

        let running_stop_on_quit =
            build_tray_menu_spec(TrayMode::LocalRunning, managed_auto, "en-US", true, false);
        assert!(
            running_stop_on_quit
                .iter()
                .any(|i| i.id == "tray:quit" && i.label.contains("Stop Local Server"))
        );

        let running_ext =
            build_tray_menu_spec(TrayMode::LocalRunning, ext_auto, "en-US", false, false);
        assert!(
            running_ext
                .iter()
                .any(|i| i.id == "tray:toggle-autostart" && !i.enabled)
        );

        // Busy state disables start/stop/restart/autostart while keeping show/quit enabled
        let busy_running =
            build_tray_menu_spec(TrayMode::LocalRunning, managed_auto, "en-US", false, true);
        assert!(
            busy_running
                .iter()
                .any(|i| i.id == "tray:stop" && !i.enabled)
        );
        assert!(
            busy_running
                .iter()
                .any(|i| i.id == "tray:restart" && !i.enabled)
        );
        assert!(
            busy_running
                .iter()
                .any(|i| i.id == "tray:toggle-autostart" && !i.enabled)
        );
        let busy_stopped =
            build_tray_menu_spec(TrayMode::LocalStopped, managed_auto, "en-US", false, true);
        assert!(
            busy_stopped
                .iter()
                .any(|i| i.id == "tray:start" && !i.enabled)
        );

        // Monotonic refresh generation rejects stale refresh overwrites
        let ctrl = TrayController::default();
        let g1 = ctrl.begin_refresh();
        let g2 = ctrl.begin_refresh();
        assert!(!ctrl.is_current_refresh(g1));
        assert!(ctrl.is_current_refresh(g2));
    }

    #[test]
    fn shutdown_and_quit_never_intercepted_by_close_to_tray() {
        assert!(!should_hide_main_on_close(true, || true));
        assert!(!should_hide_main_on_close(true, || false));
        assert_eq!(
            should_hide_main_on_close(false, || false),
            cfg!(target_os = "macos")
        );
        assert!(should_hide_main_on_close(false, || true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn menu_bar_shows_exact_unread_count_and_clears_at_zero() {
        assert_eq!(unread_title(1), "1");
        assert_eq!(unread_title(123), "123");
        assert_eq!(unread_title(0), "");
    }
}
