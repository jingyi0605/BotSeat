//! Persists and restores the `main` desktop window's size, relative position within
//! its monitor work area, target monitor fingerprint, and maximized state across
//! macOS and Windows launches.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Monitor, Position, Size, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::MAIN_WINDOW_LABEL;

pub const WINDOW_STATE_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_WINDOW_WIDTH: f64 = 1320.0;
pub const DEFAULT_WINDOW_HEIGHT: f64 = 840.0;
pub const DEFAULT_MIN_WIDTH: f64 = 920.0;
pub const DEFAULT_MIN_HEIGHT: f64 = 620.0;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
const RESTORE_SUPPRESS_DURATION: Duration = Duration::from_millis(450);

/// Platform coordinate space used for monitor work areas and outer window coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordSpace {
    /// Unified logical point space (macOS AppKit, Linux).
    Logical,
    /// Virtual desktop physical pixel space (Windows Win32).
    Physical,
}

impl CoordSpace {
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Physical
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self::Logical
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedMonitorRef {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub is_primary: bool,
    pub work_area_x: i32,
    pub work_area_y: i32,
    pub work_area_width: u32,
    pub work_area_height: u32,
    #[serde(default = "default_scale_factor")]
    pub scale_factor: f64,
}

fn default_scale_factor() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedMainWindowState {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Inner (client) logical width in points/DIPs.
    pub width: f64,
    /// Inner (client) logical height in points/DIPs.
    pub height: f64,
    /// Relative horizontal position within the monitor work area's free horizontal travel `[0.0, 1.0]`.
    pub rel_x: f64,
    /// Relative vertical position within the monitor work area's free vertical travel `[0.0, 1.0]`.
    pub rel_y: f64,
    /// Whether the window was maximized when saved. Normal bounds stay preserved underneath.
    #[serde(default)]
    pub maximized: bool,
    /// Fingerprint of the monitor holding the window when saved.
    pub monitor: SavedMonitorRef,
}

fn default_version() -> u32 {
    WINDOW_STATE_SCHEMA_VERSION
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorSnapshot {
    pub name: Option<String>,
    pub is_primary: bool,
    pub work_area_x: f64,
    pub work_area_y: f64,
    pub work_area_width: f64,
    pub work_area_height: f64,
    pub scale_factor: f64,
}

impl MonitorSnapshot {
    pub fn coord_scale(&self, space: CoordSpace) -> f64 {
        match space {
            CoordSpace::Logical => 1.0,
            CoordSpace::Physical => self.scale_factor.max(0.5),
        }
    }

    pub fn logical_work_area_size(&self, space: CoordSpace) -> (f64, f64) {
        let cs = self.coord_scale(space);
        (self.work_area_width / cs, self.work_area_height / cs)
    }

    pub fn to_saved_ref(&self) -> SavedMonitorRef {
        SavedMonitorRef {
            name: self.name.clone(),
            is_primary: self.is_primary,
            work_area_x: self.work_area_x.round() as i32,
            work_area_y: self.work_area_y.round() as i32,
            work_area_width: self.work_area_width.max(1.0).round() as u32,
            work_area_height: self.work_area_height.max(1.0).round() as u32,
            scale_factor: self.scale_factor.max(0.5),
        }
    }
}

/// Logical frame overhead between outer window rect and inner client rect.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WindowChrome {
    pub width: f64,
    pub height: f64,
    /// Invisible DWM shadow border on left/right/bottom in logical DIPs (Windows only; 0 on macOS).
    pub invisible_border: f64,
}

impl WindowChrome {
    pub fn from_sizes(
        outer_w: f64,
        outer_h: f64,
        inner_w: f64,
        inner_h: f64,
        scale_factor: f64,
        space: CoordSpace,
    ) -> Self {
        let cs = match space {
            CoordSpace::Logical => 1.0,
            CoordSpace::Physical => scale_factor.max(0.5),
        };
        let width = ((outer_w - inner_w) / cs).max(0.0);
        let height = ((outer_h - inner_h) / cs).max(0.0);
        let invisible_border = match space {
            CoordSpace::Logical => 0.0,
            // Standard Win32 decorated windows include ~1 DIP visible frame + ~7 DIP invisible
            // DWM resize shadow on left, right, and bottom edges.
            CoordSpace::Physical => {
                if width >= 4.0 {
                    (width / 2.0 - 1.0).max(0.0)
                } else {
                    0.0
                }
            }
        };
        Self {
            width,
            height,
            invisible_border,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RestorePlan {
    pub inner_width_logical: f64,
    pub inner_height_logical: f64,
    pub inner_width_physical: u32,
    pub inner_height_physical: u32,
    pub outer_x: f64,
    pub outer_y: f64,
    pub maximized: bool,
    pub target_scale_factor: f64,
}

/// Captures a normal (non-maximized, non-minimized, non-fullscreen) window's logical inner size
/// and relative position inside its monitor work area.
#[allow(clippy::too_many_arguments)]
pub fn capture_normal_state(
    outer_x: f64,
    outer_y: f64,
    outer_w: f64,
    outer_h: f64,
    inner_w_logical: f64,
    inner_h_logical: f64,
    chrome: WindowChrome,
    monitor: &MonitorSnapshot,
    space: CoordSpace,
) -> Option<SavedMainWindowState> {
    if !outer_x.is_finite()
        || !outer_y.is_finite()
        || !outer_w.is_finite()
        || !outer_h.is_finite()
        || !inner_w_logical.is_finite()
        || !inner_h_logical.is_finite()
    {
        return None;
    }
    if inner_w_logical < 100.0 || inner_h_logical < 100.0 || outer_w < 100.0 || outer_h < 100.0 {
        return None;
    }

    let cs = monitor.coord_scale(space);
    let inset = (chrome.invisible_border * cs).round();
    let vis_x = outer_x + inset;
    let vis_y = outer_y;
    let vis_w = (outer_w - 2.0 * inset).max(1.0);
    let vis_h = (outer_h - inset).max(1.0);

    let free_w = monitor.work_area_width - vis_w;
    let free_h = monitor.work_area_height - vis_h;
    let rel_x = if free_w > 1.0 {
        ((vis_x - monitor.work_area_x) / free_w).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let rel_y = if free_h > 1.0 {
        ((vis_y - monitor.work_area_y) / free_h).clamp(0.0, 1.0)
    } else {
        0.5
    };

    Some(SavedMainWindowState {
        version: WINDOW_STATE_SCHEMA_VERSION,
        width: inner_w_logical.round(),
        height: inner_h_logical.round(),
        rel_x,
        rel_y,
        maximized: false,
        monitor: monitor.to_saved_ref(),
    })
}

/// Matches the best live monitor for a saved monitor fingerprint.
pub fn select_target_monitor<'a>(
    saved: &SavedMonitorRef,
    monitors: &'a [MonitorSnapshot],
) -> Option<&'a MonitorSnapshot> {
    if monitors.is_empty() {
        return None;
    }

    // 1. Match by monitor name (disambiguating identical models by closest work area).
    if let Some(saved_name) = saved.name.as_deref().filter(|s| !s.is_empty()) {
        let named: Vec<&MonitorSnapshot> = monitors
            .iter()
            .filter(|m| m.name.as_deref() == Some(saved_name))
            .collect();
        if named.len() == 1 {
            return Some(named[0]);
        }
        if named.len() > 1 {
            return named
                .into_iter()
                .min_by(|a, b| monitor_distance(saved, a).total_cmp(&monitor_distance(saved, b)));
        }
    }

    // 2. If the saved monitor was primary, follow the current primary display.
    if saved.is_primary {
        return monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first());
    }

    // 3. Otherwise check for an exact work-area rect match (e.g. monitor name changed after driver update).
    if let Some(exact) = monitors.iter().find(|m| {
        m.work_area_x.round() as i32 == saved.work_area_x
            && m.work_area_y.round() as i32 == saved.work_area_y
            && m.work_area_width.round() as u32 == saved.work_area_width
            && m.work_area_height.round() as u32 == saved.work_area_height
    }) {
        return Some(exact);
    }

    // 4. Fallback to the current primary monitor.
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
}

fn monitor_distance(saved: &SavedMonitorRef, candidate: &MonitorSnapshot) -> f64 {
    (candidate.work_area_x - saved.work_area_x as f64).abs()
        + (candidate.work_area_y - saved.work_area_y as f64).abs()
        + (candidate.work_area_width - saved.work_area_width as f64).abs()
        + (candidate.work_area_height - saved.work_area_height as f64).abs()
}

/// Computes the exact restored window geometry for `saved` on the available `monitors`.
pub fn compute_restore_plan(
    saved: &SavedMainWindowState,
    monitors: &[MonitorSnapshot],
    chrome: WindowChrome,
    min_width: f64,
    min_height: f64,
    space: CoordSpace,
) -> Option<RestorePlan> {
    if !saved.width.is_finite()
        || !saved.height.is_finite()
        || !saved.rel_x.is_finite()
        || !saved.rel_y.is_finite()
        || saved.width < 100.0
        || saved.height < 100.0
    {
        return None;
    }

    let target = select_target_monitor(&saved.monitor, monitors)?;
    let cs = target.coord_scale(space);
    let (wa_w_logical, wa_h_logical) = target.logical_work_area_size(space);
    if wa_w_logical < 100.0 || wa_h_logical < 100.0 {
        return None;
    }

    let vis_chrome_w = (chrome.width - 2.0 * chrome.invisible_border).max(0.0);
    let vis_chrome_h = (chrome.height - chrome.invisible_border).max(0.0);
    let max_inner_w = (wa_w_logical - vis_chrome_w).max(1.0);
    let max_inner_h = (wa_h_logical - vis_chrome_h).max(1.0);
    let eff_min_w = min_width.max(100.0).min(max_inner_w);
    let eff_min_h = min_height.max(100.0).min(max_inner_h);

    let inner_w = saved.width.clamp(eff_min_w, max_inner_w).round();
    let inner_h = saved.height.clamp(eff_min_h, max_inner_h).round();

    let inset = (chrome.invisible_border * cs).round();
    let outer_w = ((inner_w + chrome.width) * cs).round();
    let outer_h = ((inner_h + chrome.height) * cs).round();
    let vis_w = (outer_w - 2.0 * inset).max(1.0);
    let vis_h = (outer_h - inset).max(1.0);

    let free_w = (target.work_area_width - vis_w).max(0.0);
    let free_h = (target.work_area_height - vis_h).max(0.0);
    let rel_x = saved.rel_x.clamp(0.0, 1.0);
    let rel_y = saved.rel_y.clamp(0.0, 1.0);

    let vis_x = target.work_area_x + (rel_x * free_w).round();
    let vis_y = target.work_area_y + (rel_y * free_h).round();
    let outer_x = vis_x - inset;
    let outer_y = vis_y;

    let target_scale = target.scale_factor.max(0.5);
    Some(RestorePlan {
        inner_width_logical: inner_w,
        inner_height_logical: inner_h,
        inner_width_physical: (inner_w * target_scale).round().max(1.0) as u32,
        inner_height_physical: (inner_h * target_scale).round().max(1.0) as u32,
        outer_x,
        outer_y,
        maximized: saved.maximized,
        target_scale_factor: target_scale,
    })
}

struct StoreInner {
    state: Option<SavedMainWindowState>,
    dirty: bool,
    suppress_until: Option<Instant>,
}

pub struct WindowStateStore {
    path: PathBuf,
    inner: Arc<Mutex<StoreInner>>,
    save_gen: Arc<AtomicU64>,
    pending_maximize_on_show: AtomicBool,
}

impl WindowStateStore {
    pub fn load_or_empty(path: PathBuf) -> Self {
        let state = read_state_from_disk(&path);
        Self {
            path,
            inner: Arc::new(Mutex::new(StoreInner {
                state,
                dirty: false,
                suppress_until: None,
            })),
            save_gen: Arc::new(AtomicU64::new(0)),
            pending_maximize_on_show: AtomicBool::new(false),
        }
    }

    pub fn from_app(app: &AppHandle) -> Self {
        let base_dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        Self::load_or_empty(base_dir.join("window-state.json"))
    }

    pub fn get(&self) -> Option<SavedMainWindowState> {
        self.inner.lock().ok().and_then(|g| g.state.clone())
    }

    pub fn suppress_events_for(&self, duration: Duration) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.suppress_until = Some(Instant::now() + duration);
        }
    }

    pub fn is_suppressed(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.suppress_until)
            .is_some_and(|until| Instant::now() < until)
    }

    pub fn set_pending_maximize_on_show(&self, pending: bool) {
        self.pending_maximize_on_show
            .store(pending, Ordering::SeqCst);
    }

    pub fn take_pending_maximize_on_show(&self) -> bool {
        self.pending_maximize_on_show.swap(false, Ordering::SeqCst)
    }

    /// Updates in-memory state if changed. Returns `true` when dirty and needing persistence.
    pub fn update_in_memory(&self, next: SavedMainWindowState) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if guard.state.as_ref() == Some(&next) {
            return false;
        }
        guard.state = Some(next);
        guard.dirty = true;
        true
    }

    /// Marks the window as maximized while preserving its last known normal bounds underneath.
    pub fn mark_maximized_in_memory(&self, monitor: &MonitorSnapshot) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let mut next = guard.state.clone().unwrap_or_else(|| SavedMainWindowState {
            version: WINDOW_STATE_SCHEMA_VERSION,
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            rel_x: 0.5,
            rel_y: 0.5,
            maximized: true,
            monitor: monitor.to_saved_ref(),
        });
        next.maximized = true;
        next.monitor = monitor.to_saved_ref();
        if guard.state.as_ref() == Some(&next) {
            return false;
        }
        guard.state = Some(next);
        guard.dirty = true;
        true
    }

    pub fn schedule_debounced_flush(&self) {
        let generation = self.save_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let save_gen = Arc::clone(&self.save_gen);
        let inner = Arc::clone(&self.inner);
        let path = self.path.clone();

        std::thread::spawn(move || {
            std::thread::sleep(SAVE_DEBOUNCE);
            if save_gen.load(Ordering::SeqCst) != generation {
                return;
            }
            if let Err(err) = flush_inner(&path, &inner) {
                tracing::warn!("Failed to persist debounced window state: {err}");
            }
        });
    }

    pub fn flush_now(&self) -> DesktopResult<()> {
        // Bump generation so any in-flight debounce thread becomes a no-op.
        self.save_gen.fetch_add(1, Ordering::SeqCst);
        flush_inner(&self.path, &self.inner)
    }
}

fn flush_inner(path: &Path, inner: &Mutex<StoreInner>) -> DesktopResult<()> {
    let snapshot = {
        let Ok(mut guard) = inner.lock() else {
            return Err(DesktopError::storage("Window state mutex poisoned"));
        };
        if !guard.dirty {
            return Ok(());
        }
        let Some(state) = guard.state.clone() else {
            guard.dirty = false;
            return Ok(());
        };
        guard.dirty = false;
        state
    };
    write_state_atomic(path, &snapshot)
}

fn read_state_from_disk(path: &Path) -> Option<SavedMainWindowState> {
    let raw = fs::read_to_string(path).ok()?;
    let state: SavedMainWindowState = serde_json::from_str(&raw).ok()?;
    if !state.width.is_finite()
        || !state.height.is_finite()
        || !state.rel_x.is_finite()
        || !state.rel_y.is_finite()
        || state.width < 100.0
        || state.height < 100.0
    {
        return None;
    }
    Some(state)
}

fn write_state_atomic(path: &Path, state: &SavedMainWindowState) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            DesktopError::storage(format!("Failed to create window state dir: {e}"))
        })?;
    }
    let tmp = path.with_extension("json.next");
    let json = serde_json::to_vec_pretty(state)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize window state: {e}")))?;

    fs::write(&tmp, &json)
        .map_err(|e| DesktopError::storage(format!("Failed to write temp window state: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }

    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit window state: {e}")))?;
    Ok(())
}

fn monitor_to_snapshot(m: &Monitor, is_primary: bool, space: CoordSpace) -> MonitorSnapshot {
    let scale = m.scale_factor().max(0.5);
    let wa = m.work_area();
    let (wa_x, wa_y, wa_w, wa_h) = match space {
        CoordSpace::Logical => (
            wa.position.x as f64 / scale,
            wa.position.y as f64 / scale,
            wa.size.width as f64 / scale,
            wa.size.height as f64 / scale,
        ),
        CoordSpace::Physical => (
            wa.position.x as f64,
            wa.position.y as f64,
            wa.size.width as f64,
            wa.size.height as f64,
        ),
    };
    MonitorSnapshot {
        name: m.name().cloned(),
        is_primary,
        work_area_x: wa_x,
        work_area_y: wa_y,
        work_area_width: wa_w,
        work_area_height: wa_h,
        scale_factor: scale,
    }
}

fn same_tauri_monitor(a: &Monitor, b: &Monitor) -> bool {
    a.position() == b.position() && a.size() == b.size() && a.name() == b.name()
}

fn query_live_monitors(app: &AppHandle, space: CoordSpace) -> Vec<MonitorSnapshot> {
    let primary = app.primary_monitor().ok().flatten();
    let monitors = app.available_monitors().unwrap_or_default();
    let mut snapshots: Vec<MonitorSnapshot> = monitors
        .iter()
        .map(|m| {
            let is_primary = primary.as_ref().is_some_and(|p| same_tauri_monitor(m, p));
            monitor_to_snapshot(m, is_primary, space)
        })
        .collect();
    if !snapshots.is_empty() && !snapshots.iter().any(|m| m.is_primary) {
        snapshots[0].is_primary = true;
    }
    snapshots
}

fn read_window_chrome(window: &WebviewWindow, space: CoordSpace) -> WindowChrome {
    let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
    let (Ok(outer), Ok(inner)) = (window.outer_size(), window.inner_size()) else {
        return WindowChrome::default();
    };
    match space {
        CoordSpace::Logical => WindowChrome::from_sizes(
            outer.width as f64 / scale,
            outer.height as f64 / scale,
            inner.width as f64 / scale,
            inner.height as f64 / scale,
            scale,
            space,
        ),
        CoordSpace::Physical => WindowChrome::from_sizes(
            outer.width as f64,
            outer.height as f64,
            inner.width as f64,
            inner.height as f64,
            scale,
            space,
        ),
    }
}

fn configured_min_size(app: &AppHandle) -> (f64, f64) {
    let cfg = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN_WINDOW_LABEL);
    let min_w = cfg.and_then(|w| w.min_width).unwrap_or(DEFAULT_MIN_WIDTH);
    let min_h = cfg.and_then(|w| w.min_height).unwrap_or(DEFAULT_MIN_HEIGHT);
    (min_w, min_h)
}

/// Restores saved geometry onto the `main` window at startup (before glass/traffic-lights setup
/// and before showing the window). Returns `Some(maximized)` when a saved plan was applied, or
/// `None` when falling back to the centered default `tauri.conf.json` geometry.
pub fn restore_main_window_geometry(
    app: &AppHandle,
    window: &WebviewWindow,
    store: &WindowStateStore,
) -> Option<bool> {
    let space = CoordSpace::current();
    let (min_w, min_h) = configured_min_size(app);
    let chrome = read_window_chrome(window, space);
    let monitors = query_live_monitors(app, space);

    store.suppress_events_for(RESTORE_SUPPRESS_DURATION);

    let plan = store
        .get()
        .and_then(|saved| compute_restore_plan(&saved, &monitors, chrome, min_w, min_h, space));

    if let Some(plan) = plan {
        apply_restore_plan(app, window, &plan);
        Some(plan.maximized)
    } else {
        // First launch or invalid state file: keep default tauri.conf.json size, centered cleanly.
        let _ = window.center();
        None
    }
}

/// Reveals the `main` window after startup geometry and native styling are applied, honoring
/// `--minimized` and restored maximized state.
pub fn reveal_main_window(
    window: &WebviewWindow,
    store: &WindowStateStore,
    restored_maximized: Option<bool>,
    start_minimized: bool,
) {
    let should_maximize = restored_maximized.unwrap_or(false);
    if start_minimized {
        store.set_pending_maximize_on_show(should_maximize);
        let _ = window.hide();
        return;
    }

    let _ = window.show();
    if should_maximize {
        store.suppress_events_for(RESTORE_SUPPRESS_DURATION);
        let _ = window.maximize();
    }
    let _ = window.set_focus();
}

fn apply_restore_plan(app: &AppHandle, window: &WebviewWindow, plan: &RestorePlan) {
    #[cfg(target_os = "macos")]
    {
        if apply_restore_plan_macos_sync(app, window, plan) {
            return;
        }
        let _ = window.set_size(Size::Logical(tauri::LogicalSize::new(
            plan.inner_width_logical,
            plan.inner_height_logical,
        )));
        let _ = window.set_position(Position::Logical(tauri::LogicalPosition::new(
            plan.outer_x,
            plan.outer_y,
        )));
    }

    #[cfg(target_os = "windows")]
    {
        use tauri::{PhysicalPosition, PhysicalSize};

        let _ = app;
        let target_x = plan.outer_x.round() as i32;
        let target_y = plan.outer_y.round() as i32;

        // Move HWND synchronously onto the target monitor first so any cross-DPI WM_DPICHANGED
        // runs immediately before sizing the client area at the target monitor's DPI.
        if let Ok(raw_hwnd) = window.hwnd() {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{
                SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
            };
            unsafe {
                let _ = SetWindowPos(
                    HWND(raw_hwnd.0),
                    None,
                    target_x,
                    target_y,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }

        let _ = window.set_size(Size::Physical(PhysicalSize::new(
            plan.inner_width_physical,
            plan.inner_height_physical,
        )));
        let _ = window.set_position(Position::Physical(PhysicalPosition::new(
            target_x, target_y,
        )));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
        let _ = window.set_size(Size::Logical(tauri::LogicalSize::new(
            plan.inner_width_logical,
            plan.inner_height_logical,
        )));
        let _ = window.set_position(Position::Logical(tauri::LogicalPosition::new(
            plan.outer_x,
            plan.outer_y,
        )));
    }
}

/// Applies the restored frame synchronously on the macOS main thread so `window.show()`
/// immediately displays the window at its restored position and size without a 1-frame jump.
#[cfg(target_os = "macos")]
fn apply_restore_plan_macos_sync(
    app: &AppHandle,
    window: &WebviewWindow,
    plan: &RestorePlan,
) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSWindow;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Some(primary) = app.primary_monitor().ok().flatten() else {
        return false;
    };
    let primary_scale = primary.scale_factor().max(0.5);
    let primary_height = primary.size().height as f64 / primary_scale;
    if !primary_height.is_finite() || primary_height <= 0.0 {
        return false;
    }

    let Ok(raw) = window.ns_window() else {
        return false;
    };
    if raw.is_null() {
        return false;
    }

    // SAFETY: Verified on the macOS main thread with a live Tauri NSWindow pointer.
    let ns_win = unsafe { &*(raw as *const NSWindow) };
    let content_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(plan.inner_width_logical, plan.inner_height_logical),
    );
    let frame_size = ns_win.frameRectForContentRect(content_rect).size;
    let appkit_y = primary_height - (plan.outer_y + frame_size.height);
    let target_frame = NSRect::new(NSPoint::new(plan.outer_x, appkit_y), frame_size);
    ns_win.setFrame_display(target_frame, false);
    true
}

/// Applies a deferred maximize if the app started with `--minimized` while saved maximized.
pub fn apply_pending_maximize_if_needed(app: &AppHandle, window: &WebviewWindow) {
    let Some(store) = app.try_state::<WindowStateStore>() else {
        return;
    };
    if store.take_pending_maximize_on_show() {
        store.suppress_events_for(RESTORE_SUPPRESS_DURATION);
        let _ = window.maximize();
    }
}

fn snapshot_live_window_into_store(app: &AppHandle, store: &WindowStateStore) -> bool {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return false;
    };
    if !window.is_visible().unwrap_or(false) {
        return false;
    }
    if window.is_minimized().unwrap_or(false) {
        return false;
    }
    if window.is_fullscreen().unwrap_or(false) {
        return false;
    }

    let space = CoordSpace::current();
    let primary = app.primary_monitor().ok().flatten();
    let current_mon = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| primary.clone());
    let Some(mon) = current_mon else {
        return false;
    };
    let is_primary = primary
        .as_ref()
        .is_some_and(|p| same_tauri_monitor(&mon, p));
    let mon_snap = monitor_to_snapshot(&mon, is_primary, space);

    if window.is_maximized().unwrap_or(false) {
        return store.mark_maximized_in_memory(&mon_snap);
    }

    let Ok(outer_pos) = window.outer_position() else {
        return false;
    };
    let Ok(outer_size) = window.outer_size() else {
        return false;
    };
    let Ok(inner_size) = window.inner_size() else {
        return false;
    };
    let win_scale = window
        .scale_factor()
        .unwrap_or(mon_snap.scale_factor)
        .max(0.5);
    let chrome = read_window_chrome(&window, space);

    let (outer_x, outer_y, outer_w, outer_h) = match space {
        CoordSpace::Logical => (
            outer_pos.x as f64 / win_scale,
            outer_pos.y as f64 / win_scale,
            outer_size.width as f64 / win_scale,
            outer_size.height as f64 / win_scale,
        ),
        CoordSpace::Physical => (
            outer_pos.x as f64,
            outer_pos.y as f64,
            outer_size.width as f64,
            outer_size.height as f64,
        ),
    };
    let inner_w_logical = inner_size.width as f64 / win_scale;
    let inner_h_logical = inner_size.height as f64 / win_scale;

    let Some(captured) = capture_normal_state(
        outer_x,
        outer_y,
        outer_w,
        outer_h,
        inner_w_logical,
        inner_h_logical,
        chrome,
        &mon_snap,
        space,
    ) else {
        return false;
    };

    store.update_in_memory(captured)
}

/// Records a live `Moved` / `Resized` / `ScaleFactorChanged` event and schedules a debounced write.
pub fn record_main_window_change(app: &AppHandle) {
    let Some(store) = app.try_state::<WindowStateStore>() else {
        return;
    };
    if store.is_suppressed() {
        return;
    }
    if snapshot_live_window_into_store(app, &store) {
        store.schedule_debounced_flush();
    }
}

/// Captures the latest visible main window state (unless suppressed) and flushes immediately.
pub fn capture_and_flush_now(app: &AppHandle) {
    let Some(store) = app.try_state::<WindowStateStore>() else {
        return;
    };
    if !store.is_suppressed() {
        let _ = snapshot_live_window_into_store(app, &store);
    }
    if let Err(err) = store.flush_now() {
        tracing::warn!("Failed to flush window state: {err}");
    }
}

/// Flushes any dirty in-memory state immediately without re-querying the window.
pub fn flush_now(app: &AppHandle) {
    let Some(store) = app.try_state::<WindowStateStore>() else {
        return;
    };
    if let Err(err) = store.flush_now() {
        tracing::warn!("Failed to flush window state: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn mac_laptop_monitor() -> MonitorSnapshot {
        MonitorSnapshot {
            name: Some("Monitor #100".into()),
            is_primary: true,
            work_area_x: 0.0,
            work_area_y: 25.0,
            work_area_width: 1512.0,
            work_area_height: 916.0,
            scale_factor: 2.0,
        }
    }

    fn mac_external_monitor() -> MonitorSnapshot {
        MonitorSnapshot {
            name: Some("Monitor #200".into()),
            is_primary: false,
            work_area_x: 1512.0,
            work_area_y: 25.0,
            work_area_width: 2560.0,
            work_area_height: 1415.0,
            scale_factor: 1.0,
        }
    }

    fn win_primary_150() -> MonitorSnapshot {
        MonitorSnapshot {
            name: Some(r"\\.\DISPLAY1".into()),
            is_primary: true,
            work_area_x: 0.0,
            work_area_y: 0.0,
            work_area_width: 2560.0,
            work_area_height: 1392.0,
            scale_factor: 1.5,
        }
    }

    fn win_secondary_100() -> MonitorSnapshot {
        MonitorSnapshot {
            name: Some(r"\\.\DISPLAY2".into()),
            is_primary: false,
            work_area_x: 2560.0,
            work_area_y: 0.0,
            work_area_width: 1920.0,
            work_area_height: 1040.0,
            scale_factor: 1.0,
        }
    }

    #[test]
    fn macos_roundtrip_same_monitor_has_zero_drift() {
        let mon = mac_laptop_monitor();
        let chrome = WindowChrome::default();
        let saved = capture_normal_state(
            137.0,
            61.0,
            1240.0,
            780.0,
            1240.0,
            780.0,
            chrome,
            &mon,
            CoordSpace::Logical,
        )
        .unwrap();

        let plan = compute_restore_plan(
            &saved,
            &[mon],
            chrome,
            DEFAULT_MIN_WIDTH,
            DEFAULT_MIN_HEIGHT,
            CoordSpace::Logical,
        )
        .unwrap();

        assert_eq!(plan.inner_width_logical, 1240.0);
        assert_eq!(plan.inner_height_logical, 780.0);
        assert_eq!(plan.outer_x, 137.0);
        assert_eq!(plan.outer_y, 61.0);
        assert!(!plan.maximized);
    }

    #[test]
    fn relative_position_adapts_when_external_monitor_unplugged() {
        let ext = mac_external_monitor();
        let laptop = mac_laptop_monitor();
        let chrome = WindowChrome::default();

        // Centered horizontally, flush bottom on 27" external display
        let saved = capture_normal_state(
            1512.0 + (2560.0 - 1600.0) / 2.0,
            25.0 + (1415.0 - 1000.0),
            1600.0,
            1000.0,
            1600.0,
            1000.0,
            chrome,
            &ext,
            CoordSpace::Logical,
        )
        .unwrap();
        assert!((saved.rel_x - 0.5).abs() < 1e-6);
        assert!((saved.rel_y - 1.0).abs() < 1e-6);

        // External display unplugged -> falls back to laptop display, clamped to fit work area
        let plan = compute_restore_plan(
            &saved,
            std::slice::from_ref(&laptop),
            chrome,
            DEFAULT_MIN_WIDTH,
            DEFAULT_MIN_HEIGHT,
            CoordSpace::Logical,
        )
        .unwrap();
        assert_eq!(plan.inner_width_logical, laptop.work_area_width);
        assert_eq!(plan.inner_height_logical, laptop.work_area_height);
        assert_eq!(plan.outer_x, laptop.work_area_x);
        assert_eq!(plan.outer_y, laptop.work_area_y);

        // Smaller window placed at right-center on external monitor stays flush-right on laptop
        let right_saved = capture_normal_state(
            1512.0 + (2560.0 - 1100.0),
            25.0 + (1415.0 - 700.0) / 2.0,
            1100.0,
            700.0,
            1100.0,
            700.0,
            chrome,
            &ext,
            CoordSpace::Logical,
        )
        .unwrap();
        let right_plan = compute_restore_plan(
            &right_saved,
            std::slice::from_ref(&laptop),
            chrome,
            DEFAULT_MIN_WIDTH,
            DEFAULT_MIN_HEIGHT,
            CoordSpace::Logical,
        )
        .unwrap();
        assert_eq!(right_plan.inner_width_logical, 1100.0);
        assert_eq!(right_plan.inner_height_logical, 700.0);
        assert_eq!(right_plan.outer_x, laptop.work_area_width - 1100.0);
        assert_eq!(
            right_plan.outer_y,
            laptop.work_area_y + ((laptop.work_area_height - 700.0) / 2.0).round()
        );
    }

    #[test]
    fn windows_mixed_dpi_and_dwm_border_roundtrip_has_zero_drift() {
        let primary = win_primary_150();
        let secondary = win_secondary_100();

        // Standard Win32 decorated chrome at 100% DPI: outer = inner + (16, 39), invisible border = 7
        let chrome =
            WindowChrome::from_sizes(1336.0, 879.0, 1320.0, 840.0, 1.0, CoordSpace::Physical);
        assert_eq!(chrome.width, 16.0);
        assert_eq!(chrome.height, 39.0);
        assert_eq!(chrome.invisible_border, 7.0);

        // Flush-left on secondary 100% monitor (outer_x = 2560 - 7 = 2553)
        let saved = capture_normal_state(
            2553.0,
            0.0,
            1216.0,
            839.0,
            1200.0,
            800.0,
            chrome,
            &secondary,
            CoordSpace::Physical,
        )
        .unwrap();
        assert!((saved.rel_x - 0.0).abs() < 1e-6);
        assert!((saved.rel_y - 0.0).abs() < 1e-6);

        let plan = compute_restore_plan(
            &saved,
            &[primary, secondary],
            chrome,
            DEFAULT_MIN_WIDTH,
            DEFAULT_MIN_HEIGHT,
            CoordSpace::Physical,
        )
        .unwrap();
        assert_eq!(plan.inner_width_logical, 1200.0);
        assert_eq!(plan.inner_height_logical, 800.0);
        assert_eq!(plan.inner_width_physical, 1200);
        assert_eq!(plan.inner_height_physical, 800);
        assert_eq!(plan.outer_x, 2553.0);
        assert_eq!(plan.outer_y, 0.0);
    }

    #[test]
    fn windows_150_percent_dpi_roundtrip_scales_physical_inner_size() {
        let primary = win_primary_150();
        // At 150% DPI: chrome physical = (24, 58.5) -> logical = (16, 39), inset = 7 logical -> 11 phys
        let chrome =
            WindowChrome::from_sizes(2004.0, 1318.5, 1980.0, 1260.0, 1.5, CoordSpace::Physical);
        let saved = capture_normal_state(
            300.0,
            120.0,
            1824.0,
            1108.5,
            1200.0,
            700.0,
            chrome,
            &primary,
            CoordSpace::Physical,
        )
        .unwrap();

        let plan = compute_restore_plan(
            &saved,
            &[primary],
            chrome,
            DEFAULT_MIN_WIDTH,
            DEFAULT_MIN_HEIGHT,
            CoordSpace::Physical,
        )
        .unwrap();
        assert_eq!(plan.inner_width_logical, 1200.0);
        assert_eq!(plan.inner_height_logical, 700.0);
        assert_eq!(plan.inner_width_physical, 1800);
        assert_eq!(plan.inner_height_physical, 1050);
        assert!((plan.outer_x - 300.0).abs() <= 1.0);
        assert!((plan.outer_y - 120.0).abs() <= 1.0);
    }

    #[test]
    fn disambiguates_identical_monitor_names_by_work_area() {
        let left = MonitorSnapshot {
            name: Some("Monitor #999".into()),
            is_primary: true,
            work_area_x: 0.0,
            work_area_y: 25.0,
            work_area_width: 2560.0,
            work_area_height: 1415.0,
            scale_factor: 2.0,
        };
        let right = MonitorSnapshot {
            name: Some("Monitor #999".into()),
            is_primary: false,
            work_area_x: 2560.0,
            work_area_y: 25.0,
            work_area_width: 2560.0,
            work_area_height: 1415.0,
            scale_factor: 2.0,
        };

        let saved_ref = right.to_saved_ref();
        let monitors = [left, right.clone()];
        let chosen = select_target_monitor(&saved_ref, &monitors).unwrap();
        assert_eq!(chosen.work_area_x, right.work_area_x);
    }

    #[test]
    fn enforces_min_size_and_work_area_bounds_on_restore() {
        let small = MonitorSnapshot {
            name: Some("Monitor #Small".into()),
            is_primary: true,
            work_area_x: 0.0,
            work_area_y: 25.0,
            work_area_width: 1280.0,
            work_area_height: 750.0,
            scale_factor: 1.0,
        };
        let saved = SavedMainWindowState {
            version: WINDOW_STATE_SCHEMA_VERSION,
            width: 600.0,
            height: 400.0,
            rel_x: 1.5,
            rel_y: -0.2,
            maximized: false,
            monitor: small.to_saved_ref(),
        };
        let plan = compute_restore_plan(
            &saved,
            std::slice::from_ref(&small),
            WindowChrome::default(),
            DEFAULT_MIN_WIDTH,
            DEFAULT_MIN_HEIGHT,
            CoordSpace::Logical,
        )
        .unwrap();
        assert_eq!(plan.inner_width_logical, DEFAULT_MIN_WIDTH);
        assert_eq!(plan.inner_height_logical, DEFAULT_MIN_HEIGHT);
        // rel_x clamped to 1.0 -> flush right; rel_y clamped to 0.0 -> flush top
        assert_eq!(plan.outer_x, small.work_area_width - DEFAULT_MIN_WIDTH);
        assert_eq!(plan.outer_y, small.work_area_y);
    }

    #[test]
    fn maximized_preserves_underlying_normal_bounds_and_persists_atomically() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        let store = WindowStateStore::load_or_empty(path.clone());
        let mon = mac_laptop_monitor();
        let chrome = WindowChrome::default();

        let normal = capture_normal_state(
            120.0,
            50.0,
            1180.0,
            760.0,
            1180.0,
            760.0,
            chrome,
            &mon,
            CoordSpace::Logical,
        )
        .unwrap();
        assert!(store.update_in_memory(normal.clone()));
        assert!(store.mark_maximized_in_memory(&mon));
        store.flush_now().unwrap();

        let reloaded = WindowStateStore::load_or_empty(path).get().unwrap();
        assert!(reloaded.maximized);
        assert_eq!(reloaded.width, normal.width);
        assert_eq!(reloaded.height, normal.height);
        assert!((reloaded.rel_x - normal.rel_x).abs() < 1e-9);
        assert!((reloaded.rel_y - normal.rel_y).abs() < 1e-9);
    }

    #[test]
    fn rejects_corrupt_or_bogus_window_state_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("window-state.json");
        fs::write(&path, "{not valid json").unwrap();
        assert!(
            WindowStateStore::load_or_empty(path.clone())
                .get()
                .is_none()
        );

        fs::write(
            &path,
            r#"{"version":1,"width":10,"height":10,"relX":0.5,"relY":0.5,"maximized":false,"monitor":{"isPrimary":true,"workAreaX":0,"workAreaY":0,"workAreaWidth":1440,"workAreaHeight":900,"scaleFactor":2.0}}"#,
        )
        .unwrap();
        assert!(WindowStateStore::load_or_empty(path).get().is_none());
    }
}
