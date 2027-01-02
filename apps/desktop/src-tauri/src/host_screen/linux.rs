//! Native Linux X11 `HostScreenPlatform` backend (`Spec 013.3`):
//! - Session detection: distinguishes X11 (+ XTEST) from Wayland/headless so unsupported sessions
//!   honestly report `screen_supported = false` (`unavailable`).
//! - Display enumeration via XRandR (`get_screen_resources_current` + CRTC/primary output) with
//!   clean root-window fallback for minimal Xvfb servers.
//! - Native RGBA capture via X11 `GetImage` (strip-based to stay well below X11 max-reply limits,
//!   decoding root Visual RGB masks).
//! - Visible window & running app listing, `focus_app`, and `inspect_target` via EWMH
//!   (`_NET_CLIENT_LIST_STACKING`, `_NET_WM_NAME`, `WM_CLASS`, `_NET_WM_PID`, `_NET_ACTIVE_WINDOW`).
//! - Drive input injection via XTest (`fake_input`) with live keymap lookup and temporary scratch
//!   keycode mapping for non-ASCII Unicode text.
//! - Global non-injected input monitor via XInput2 (`RAW_KEY_PRESS` / `RAW_BUTTON_PRESS` /
//!   `RAW_MOTION`) paired with a bounded synthetic-event filter to prevent self-takeover while
//!   preserving instant `Esc×2` emergency stop and user takeover.
//! - Background control actions (`ax_press` / `ax_focus` / `ax_insert_text`) explicitly return
//!   `ax_unsupported` without silently downgrading to Drive.

use std::collections::{HashMap, HashSet};
use std::os::unix::io::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenBounds, TargetInspection,
};
use botseat_host_bridge::screen::{
    PrivacyWindowRect, RawRgbaFrame, ScreenPermissionsSnapshot, UserInputEvent,
};
use tokio::sync::mpsc;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr;
use x11rb::protocol::xinput::{self, Device, XIEventMask};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, EventMask, ImageFormat, ImageOrder, InputFocus, MapState, StackMode,
    Visualtype, Window,
};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;

// Standard X11 keysyms (X11/keysymdef.h)
const XK_BACKSPACE: u32 = 0xFF08;
const XK_TAB: u32 = 0xFF09;
const XK_RETURN: u32 = 0xFF0D;
const XK_ESCAPE: u32 = 0xFF1B;
const XK_HOME: u32 = 0xFF50;
const XK_LEFT: u32 = 0xFF51;
const XK_UP: u32 = 0xFF52;
const XK_RIGHT: u32 = 0xFF53;
const XK_DOWN: u32 = 0xFF54;
const XK_PAGE_UP: u32 = 0xFF55;
const XK_PAGE_DOWN: u32 = 0xFF56;
const XK_END: u32 = 0xFF57;
const XK_F1: u32 = 0xFFBE;
const XK_F2: u32 = 0xFFBF;
const XK_F3: u32 = 0xFFC0;
const XK_F4: u32 = 0xFFC1;
const XK_F5: u32 = 0xFFC2;
const XK_F6: u32 = 0xFFC3;
const XK_F7: u32 = 0xFFC4;
const XK_F8: u32 = 0xFFC5;
const XK_F9: u32 = 0xFFC6;
const XK_F10: u32 = 0xFFC7;
const XK_F11: u32 = 0xFFC8;
const XK_F12: u32 = 0xFFC9;
const XK_SHIFT_L: u32 = 0xFFE1;
const XK_SHIFT_R: u32 = 0xFFE2;
const XK_CONTROL_L: u32 = 0xFFE3;
const XK_CONTROL_R: u32 = 0xFFE4;
const XK_ALT_L: u32 = 0xFFE9;
const XK_ALT_R: u32 = 0xFFEA;
const XK_SUPER_L: u32 = 0xFFEB;
const XK_SUPER_R: u32 = 0xFFEC;
const XK_DELETE: u32 = 0xFFFF;

const CAPTURE_STRIP_ROWS: u16 = 256;
const SYNTHETIC_EVENT_TTL: Duration = Duration::from_millis(300);

// ---------------------------------------------------------------------------
// Session detection & permissions
// ---------------------------------------------------------------------------

fn is_wayland_session(xdg_session_type: Option<&str>, wayland_display: Option<&str>) -> bool {
    if let Some(kind) = xdg_session_type.map(str::trim).filter(|s| !s.is_empty()) {
        return kind.eq_ignore_ascii_case("wayland");
    }
    wayland_display
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
}

fn connect_x11() -> Result<(RustConnection, usize), CoreError> {
    if is_wayland_session(
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
    ) {
        return Err(CoreError::unavailable(
            "screen_unsupported",
            "Wayland desktop sessions are not yet supported for local screen control; switch to an X11 session",
        ));
    }
    if std::env::var("DISPLAY")
        .ok()
        .as_deref()
        .is_none_or(|d| d.trim().is_empty())
    {
        return Err(CoreError::unavailable(
            "screen_unsupported",
            "DISPLAY is not set; X11 desktop session is unavailable",
        ));
    }
    x11rb::connect(None).map_err(|e| {
        CoreError::unavailable(
            "screen_unsupported",
            format!("Failed connecting to X11 display server: {e}"),
        )
    })
}

fn x11_sync(conn: &RustConnection) {
    if let Ok(cookie) = conn.get_input_focus() {
        let _ = cookie.reply();
    }
}

pub fn is_screen_supported() -> bool {
    let Ok((conn, _)) = connect_x11() else {
        return false;
    };
    xtest::get_version(&conn, 2, 2)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some()
}

pub fn check_permissions() -> ScreenPermissionsSnapshot {
    let ok = is_screen_supported();
    ScreenPermissionsSnapshot {
        screen_recording: ok,
        accessibility: ok,
    }
}

pub fn prompt_permission_guidance(_permission: &str) {}

// ---------------------------------------------------------------------------
// Synthetic input filter (prevents XTest injections from triggering takeover)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SyntheticInputFilter {
    key_presses: Vec<(u8, Instant)>,
    button_presses: Vec<(u8, Instant)>,
    motion_targets: Vec<(f64, f64, Instant)>,
}

impl SyntheticInputFilter {
    fn prune(&mut self, now: Instant) {
        self.key_presses.retain(|(_, exp)| *exp > now);
        self.button_presses.retain(|(_, exp)| *exp > now);
        self.motion_targets.retain(|(_, _, exp)| *exp > now);
    }

    fn expect_key_press(&mut self, keycode: u8) {
        let now = Instant::now();
        self.prune(now);
        self.key_presses.push((keycode, now + SYNTHETIC_EVENT_TTL));
    }

    fn expect_button_press(&mut self, button: u8) {
        let now = Instant::now();
        self.prune(now);
        self.button_presses
            .push((button, now + SYNTHETIC_EVENT_TTL));
    }

    fn expect_motion(&mut self, x: f64, y: f64) {
        let now = Instant::now();
        self.prune(now);
        self.motion_targets.push((x, y, now + SYNTHETIC_EVENT_TTL));
    }

    fn consume_key_press(&mut self, keycode: u8) -> bool {
        let now = Instant::now();
        self.prune(now);
        if let Some(pos) = self.key_presses.iter().position(|(kc, _)| *kc == keycode) {
            self.key_presses.remove(pos);
            true
        } else {
            false
        }
    }

    fn consume_button_press(&mut self, button: u8) -> bool {
        let now = Instant::now();
        self.prune(now);
        if let Some(pos) = self.button_presses.iter().position(|(b, _)| *b == button) {
            self.button_presses.remove(pos);
            true
        } else {
            false
        }
    }

    fn is_synthetic_motion(&mut self, x: f64, y: f64) -> bool {
        let now = Instant::now();
        self.prune(now);
        if let Some(pos) = self
            .motion_targets
            .iter()
            .position(|(tx, ty, _)| (tx - x).abs() <= 4.0 && (ty - y).abs() <= 4.0)
        {
            self.motion_targets.remove(pos);
            true
        } else {
            false
        }
    }
}

static SYNTHETIC_FILTER: OnceLock<Mutex<SyntheticInputFilter>> = OnceLock::new();

fn synthetic_filter() -> &'static Mutex<SyntheticInputFilter> {
    SYNTHETIC_FILTER.get_or_init(|| Mutex::new(SyntheticInputFilter::default()))
}

// ---------------------------------------------------------------------------
// Display enumeration (XRandR with root-window fallback)
// ---------------------------------------------------------------------------

pub fn list_displays() -> Result<Vec<DisplayInfo>, CoreError> {
    let (conn, screen_num) = connect_x11()?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let mut displays = Vec::new();
    let resources = randr::get_screen_resources_current(&conn, root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| (r.config_timestamp, r.outputs))
        .or_else(|| {
            randr::get_screen_resources(&conn, root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| (r.config_timestamp, r.outputs))
        });

    if let Some((config_timestamp, outputs)) = resources {
        let primary_output = randr::get_output_primary(&conn, root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.output)
            .unwrap_or(0);

        for &output in &outputs {
            let Some(info) = randr::get_output_info(&conn, output, config_timestamp)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            if info.crtc == 0 || info.connection == randr::Connection::DISCONNECTED {
                continue;
            }
            let Some(crtc) = randr::get_crtc_info(&conn, info.crtc, config_timestamp)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            if crtc.width == 0 || crtc.height == 0 {
                continue;
            }
            let raw_name = String::from_utf8_lossy(&info.name).trim().to_owned();
            let name = if raw_name.is_empty() {
                format!("Display-{}", displays.len() + 1)
            } else {
                raw_name
            };
            displays.push(DisplayInfo {
                id: format!("x11-{name}"),
                name: name.clone(),
                primary: output == primary_output,
                bounds: ScreenBounds {
                    x: f64::from(crtc.x),
                    y: f64::from(crtc.y),
                    width: f64::from(crtc.width),
                    height: f64::from(crtc.height),
                },
                scale_factor: 1.0,
            });
        }
    }

    if displays.is_empty() {
        displays.push(DisplayInfo {
            id: format!("x11-screen-{screen_num}"),
            name: "Primary Display".to_owned(),
            primary: true,
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: f64::from(screen.width_in_pixels.max(1)),
                height: f64::from(screen.height_in_pixels.max(1)),
            },
            scale_factor: 1.0,
        });
    } else if !displays.iter().any(|d| d.primary) {
        displays[0].primary = true;
    }

    displays.sort_by(|a, b| b.primary.cmp(&a.primary).then_with(|| a.id.cmp(&b.id)));
    Ok(displays)
}

// ---------------------------------------------------------------------------
// Native screen capture (`GetImage` + Visual mask decoding)
// ---------------------------------------------------------------------------

fn find_root_visual(conn: &RustConnection, screen_num: usize) -> Option<Visualtype> {
    let screen = &conn.setup().roots[screen_num];
    let target_id = screen.root_visual;
    for depth in &screen.allowed_depths {
        for visual in &depth.visuals {
            if visual.visual_id == target_id {
                return Some(*visual);
            }
        }
    }
    None
}

fn extract_channel_u8(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    let raw = (pixel & mask) >> shift;
    if max_val == 255 {
        raw as u8
    } else if max_val == 0 {
        0
    } else {
        ((raw * 255 + (max_val / 2)) / max_val) as u8
    }
}

#[derive(Clone, Copy)]
struct ZPixmapFormat {
    bpp_bytes: usize,
    msb_first: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
}

fn decode_zpixmap_to_rgba(
    raw: &[u8],
    pixel_count: usize,
    fmt: ZPixmapFormat,
    out: &mut Vec<u8>,
) -> Result<(), CoreError> {
    let needed = pixel_count.saturating_mul(fmt.bpp_bytes);
    if raw.len() < needed || !matches!(fmt.bpp_bytes, 3 | 4) {
        return Err(CoreError::unavailable(
            "screen_capture_failed",
            format!(
                "Unexpected X11 ZPixmap buffer: got {} bytes, need {} (bpp={})",
                raw.len(),
                needed,
                fmt.bpp_bytes
            ),
        ));
    }
    for chunk in raw[..needed].chunks_exact(fmt.bpp_bytes) {
        let pixel = match (fmt.bpp_bytes, fmt.msb_first) {
            (4, false) => u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            (4, true) => u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            (3, false) => u32::from_le_bytes([chunk[0], chunk[1], chunk[2], 0]),
            (3, true) => u32::from_be_bytes([0, chunk[0], chunk[1], chunk[2]]),
            _ => unreachable!(),
        };
        out.push(extract_channel_u8(pixel, fmt.red_mask));
        out.push(extract_channel_u8(pixel, fmt.green_mask));
        out.push(extract_channel_u8(pixel, fmt.blue_mask));
        out.push(255);
    }
    Ok(())
}

pub fn capture_display_rgba(display_id: &str) -> Result<RawRgbaFrame, CoreError> {
    let displays = list_displays()?;
    let target = displays
        .iter()
        .find(|d| d.id == display_id || (display_id == "primary" && d.primary))
        .or_else(|| displays.iter().find(|d| d.primary))
        .or_else(|| displays.first())
        .ok_or_else(|| {
            CoreError::validation(
                "display_not_found",
                format!("Display '{display_id}' not found on Linux X11 host"),
            )
        })?;

    let (conn, screen_num) = connect_x11()?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let root_w = i32::from(screen.width_in_pixels);
    let root_h = i32::from(screen.height_in_pixels);
    let x0 = (target.bounds.x.round() as i32).clamp(0, root_w.saturating_sub(1));
    let y0 = (target.bounds.y.round() as i32).clamp(0, root_h.saturating_sub(1));
    let w = (target.bounds.width.round() as i32).min(root_w - x0).max(1) as u16;
    let h = (target.bounds.height.round() as i32)
        .min(root_h - y0)
        .max(1) as u16;

    let (red_mask, green_mask, blue_mask) = find_root_visual(&conn, screen_num)
        .map(|v| (v.red_mask, v.green_mask, v.blue_mask))
        .unwrap_or((0x00FF_0000, 0x0000_FF00, 0x0000_00FF));
    let msb_first = conn.setup().image_byte_order == ImageOrder::MSB_FIRST;
    let bpp_bytes = conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|f| f.depth == screen.root_depth)
        .map(|f| usize::from(f.bits_per_pixel / 8))
        .filter(|&b| b == 3 || b == 4)
        .unwrap_or(4);

    let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    let mut row_offset = 0u16;
    while row_offset < h {
        let strip_h = (h - row_offset).min(CAPTURE_STRIP_ROWS);
        let reply = conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                root,
                x0 as i16,
                (y0 + i32::from(row_offset)) as i16,
                w,
                strip_h,
                !0u32,
            )
            .map_err(|e| {
                CoreError::unavailable("screen_capture_failed", format!("X11 GetImage send: {e}"))
            })?
            .reply()
            .map_err(|e| {
                CoreError::unavailable("screen_capture_failed", format!("X11 GetImage reply: {e}"))
            })?;

        let fmt = ZPixmapFormat {
            bpp_bytes,
            msb_first,
            red_mask,
            green_mask,
            blue_mask,
        };
        decode_zpixmap_to_rgba(
            &reply.data,
            usize::from(w) * usize::from(strip_h),
            fmt,
            &mut rgba,
        )?;
        row_offset += strip_h;
    }

    RawRgbaFrame::new(u32::from(w), u32::from(h), rgba)
}

// ---------------------------------------------------------------------------
// EWMH window enumeration, running apps, focus_app, inspect_target
// ---------------------------------------------------------------------------

struct X11WindowInfo {
    window: Window,
    bounds: ScreenBounds,
    title: Option<String>,
    wm_class: Option<String>,
    process_name: Option<String>,
    pid: Option<u32>,
}

fn intern_atom(conn: &RustConnection, name: &str) -> Option<Atom> {
    conn.intern_atom(false, name.as_bytes())
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
        .filter(|&a| a != 0)
}

fn read_window_string_prop(
    conn: &RustConnection,
    win: Window,
    atom: Atom,
    prop_type: Atom,
) -> Option<String> {
    let reply = conn
        .get_property(false, win, atom, prop_type, 0, 1024)
        .ok()?
        .reply()
        .ok()?;
    if reply.value.is_empty() {
        return None;
    }
    let s = String::from_utf8_lossy(&reply.value)
        .trim_end_matches('\0')
        .trim()
        .to_owned();
    (!s.is_empty()).then_some(s)
}

fn read_window_wm_class(conn: &RustConnection, win: Window) -> Option<String> {
    let reply = conn
        .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
        .ok()?
        .reply()
        .ok()?;
    if reply.value.is_empty() {
        return None;
    }
    let parts: Vec<String> = reply
        .value
        .split(|&b| b == 0)
        .filter_map(|s| {
            let txt = String::from_utf8_lossy(s).trim().to_owned();
            (!txt.is_empty()).then_some(txt)
        })
        .collect();
    parts.last().cloned().or_else(|| parts.first().cloned())
}

fn read_window_pid(conn: &RustConnection, win: Window, atom_pid: Atom) -> Option<u32> {
    let reply = conn
        .get_property(false, win, atom_pid, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    reply.value32()?.next().filter(|&p| p > 0)
}

fn read_proc_comm(pid: u32) -> Option<String> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn enumerate_ewmh_windows(conn: &RustConnection, root: Window) -> Vec<X11WindowInfo> {
    let atom_stacking = intern_atom(conn, "_NET_CLIENT_LIST_STACKING");
    let atom_list = intern_atom(conn, "_NET_CLIENT_LIST");
    let atom_net_name = intern_atom(conn, "_NET_WM_NAME");
    let atom_utf8 = intern_atom(conn, "UTF8_STRING");
    let atom_pid = intern_atom(conn, "_NET_WM_PID");

    let mut client_windows: Vec<Window> = Vec::new();
    for atom_opt in [atom_stacking, atom_list] {
        let Some(atom) = atom_opt else { continue };
        if let Ok(Ok(reply)) = conn
            .get_property(false, root, atom, AtomEnum::WINDOW, 0, 4096)
            .map(|c| c.reply())
            && let Some(iter) = reply.value32()
        {
            client_windows = iter.collect();
            if !client_windows.is_empty() {
                break;
            }
        }
    }

    // Fallback: direct root children if WM does not expose _NET_CLIENT_LIST
    if client_windows.is_empty()
        && let Ok(Ok(tree)) = conn.query_tree(root).map(|c| c.reply())
    {
        client_windows = tree.children;
    }

    let mut out = Vec::new();
    for win in client_windows {
        let Ok(Ok(attrs)) = conn.get_window_attributes(win).map(|c| c.reply()) else {
            continue;
        };
        if attrs.map_state != MapState::VIEWABLE {
            continue;
        }
        let Ok(Ok(geom)) = conn.get_geometry(win).map(|c| c.reply()) else {
            continue;
        };
        if geom.width <= 1 || geom.height <= 1 {
            continue;
        }
        let (gx, gy) = match conn
            .translate_coordinates(win, root, 0, 0)
            .map(|c| c.reply())
        {
            Ok(Ok(tr)) => (f64::from(tr.dst_x), f64::from(tr.dst_y)),
            _ => (f64::from(geom.x), f64::from(geom.y)),
        };

        let title = atom_net_name
            .zip(atom_utf8)
            .and_then(|(a, ty)| read_window_string_prop(conn, win, a, ty))
            .or_else(|| {
                read_window_string_prop(
                    conn,
                    win,
                    Atom::from(AtomEnum::WM_NAME),
                    Atom::from(AtomEnum::STRING),
                )
            });
        let wm_class = read_window_wm_class(conn, win);
        let pid = atom_pid.and_then(|a| read_window_pid(conn, win, a));
        let process_name = pid.and_then(read_proc_comm).or_else(|| wm_class.clone());

        out.push(X11WindowInfo {
            window: win,
            bounds: ScreenBounds {
                x: gx,
                y: gy,
                width: f64::from(geom.width),
                height: f64::from(geom.height),
            },
            title,
            wm_class,
            process_name,
            pid,
        });
    }
    out
}

pub fn list_visible_windows(display_id: &str) -> Result<Vec<PrivacyWindowRect>, CoreError> {
    let displays = list_displays().unwrap_or_default();
    let display_bounds = displays
        .iter()
        .find(|d| d.id == display_id)
        .or_else(|| displays.first())
        .map(|d| d.bounds);

    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let windows = enumerate_ewmh_windows(&conn, root);

    let mut out = Vec::new();
    for win in windows {
        if let Some(db) = display_bounds {
            let intersects = win.bounds.x < db.x + db.width
                && win.bounds.x + win.bounds.width > db.x
                && win.bounds.y < db.y + db.height
                && win.bounds.y + win.bounds.height > db.y;
            if !intersects {
                continue;
            }
        }
        out.push(PrivacyWindowRect {
            bundle_id: win.wm_class,
            process_name: win.process_name,
            window_title: win.title,
            bounds: win.bounds,
        });
    }
    Ok(out)
}

pub fn list_running_apps() -> Result<Vec<(String, Option<String>, u32)>, CoreError> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let windows = enumerate_ewmh_windows(&conn, root);

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for win in windows {
        let Some(pid) = win.pid else { continue };
        if !seen.insert(pid) {
            continue;
        }
        let name = win
            .process_name
            .or_else(|| win.wm_class.clone())
            .or(win.title)
            .unwrap_or_else(|| format!("pid-{pid}"));
        out.push((name, win.wm_class, pid));
        if out.len() >= 30 {
            break;
        }
    }
    Ok(out)
}

pub fn focus_app(
    app: Option<&str>,
    bundle_id: Option<&str>,
    pid: Option<u32>,
) -> Result<(), CoreError> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let windows = enumerate_ewmh_windows(&conn, root);

    let want_app = app.map(|s| s.to_ascii_lowercase());
    let want_bundle = bundle_id.map(|s| s.to_ascii_lowercase());

    let matched = windows.into_iter().rev().find(|w| {
        if let Some(target_pid) = pid
            && w.pid == Some(target_pid)
        {
            return true;
        }
        if let Some(ref bid) = want_bundle
            && w.wm_class
                .as_deref()
                .is_some_and(|c| c.to_ascii_lowercase().contains(bid))
        {
            return true;
        }
        if let Some(ref name) = want_app {
            let p_match = w
                .process_name
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().contains(name));
            let c_match = w
                .wm_class
                .as_deref()
                .is_some_and(|c| c.to_ascii_lowercase().contains(name));
            let t_match = w
                .title
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains(name));
            if p_match || c_match || t_match {
                return true;
            }
        }
        false
    });

    let Some(target) = matched else {
        return Err(CoreError::not_found(
            "app_not_found",
            "Matching Linux X11 application window not found",
        ));
    };

    if let Some(atom_active) = intern_atom(&conn, "_NET_ACTIVE_WINDOW") {
        let ev = ClientMessageEvent {
            response_type: xproto::CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target.window,
            type_: atom_active,
            data: ClientMessageData::from([1u32, x11rb::CURRENT_TIME, 0, 0, 0]),
        };
        let _ = conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        );
    }
    let _ = conn.configure_window(
        target.window,
        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
    );
    let _ = conn.set_input_focus(InputFocus::PARENT, target.window, x11rb::CURRENT_TIME);
    x11_sync(&conn);
    Ok(())
}

pub fn inspect_target(
    global_pos: Option<(f64, f64)>,
    _ax_target: Option<&HostScreenAxTarget>,
) -> Result<Option<TargetInspection>, CoreError> {
    let Some((gx, gy)) = global_pos else {
        return Ok(None);
    };
    let Ok((conn, screen_num)) = connect_x11() else {
        return Ok(None);
    };
    let root = conn.setup().roots[screen_num].root;
    let windows = enumerate_ewmh_windows(&conn, root);

    // `_NET_CLIENT_LIST_STACKING` is bottom-to-top; iterate in reverse to hit topmost window first.
    let hit = windows.into_iter().rev().find(|w| {
        gx >= w.bounds.x
            && gx <= w.bounds.x + w.bounds.width
            && gy >= w.bounds.y
            && gy <= w.bounds.y + w.bounds.height
    });

    Ok(hit.map(|w| TargetInspection {
        role: Some("Window".to_owned()),
        subrole: None,
        title: w.title,
        description: None,
        identifier: w.wm_class.clone(),
        app_name: w.process_name,
        bundle_id: w.wm_class,
        secure: false,
    }))
}

// ---------------------------------------------------------------------------
// Global non-injected input monitor (XInput2 RAW events + pipe wakeup)
// ---------------------------------------------------------------------------

pub struct InputMonitorHandle {
    stop_flag: Arc<AtomicBool>,
    stop_write_fd: Option<RawFd>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

unsafe impl Send for InputMonitorHandle {}
unsafe impl Sync for InputMonitorHandle {}

impl InputMonitorHandle {
    fn stop_and_close(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(fd) = self.stop_write_fd.take() {
            unsafe {
                let b = 1u8;
                let _ = libc::write(fd, &b as *const u8 as *const libc::c_void, 1);
                libc::close(fd);
            }
        }
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for InputMonitorHandle {
    fn drop(&mut self) {
        self.stop_and_close();
    }
}

pub fn install_input_monitor(
    tx: mpsc::UnboundedSender<UserInputEvent>,
) -> Result<InputMonitorHandle, CoreError> {
    let mut pipe_fds = [0i32; 2];
    if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
        return Err(CoreError::unavailable(
            "input_monitor_failed",
            "Failed creating Linux input monitor stop pipe",
        ));
    }
    let stop_read_fd = pipe_fds[0];
    let stop_write_fd = pipe_fds[1];
    unsafe {
        libc::fcntl(stop_read_fd, libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(stop_write_fd, libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(stop_read_fd, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(stop_write_fd, libc::F_SETFD, libc::FD_CLOEXEC);
    }

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    let join_handle = std::thread::Builder::new()
        .name("botseat-x11-screen-monitor".to_owned())
        .spawn(move || {
            let init_res: Result<(RustConnection, Window, u8), String> = (|| {
                let (conn, screen_num) = connect_x11().map_err(|e| e.message().to_owned())?;
                xinput::xi_query_version(&conn, 2, 0)
                    .map_err(|e| format!("XInput2 query failed: {e}"))?
                    .reply()
                    .map_err(|e| format!("XInput2 unavailable on X server: {e}"))?;

                let root = conn.setup().roots[screen_num].root;
                let mask = xinput::EventMask {
                    deviceid: u16::from(Device::ALL_MASTER),
                    mask: vec![
                        XIEventMask::RAW_KEY_PRESS
                            | XIEventMask::RAW_BUTTON_PRESS
                            | XIEventMask::RAW_MOTION,
                    ],
                };
                xinput::xi_select_events(&conn, root, &[mask])
                    .map_err(|e| format!("XISelectEvents failed: {e}"))?;
                conn.flush().map_err(|e| format!("X11 flush failed: {e}"))?;

                let esc_kc = build_keymap(&conn)
                    .lookup_keysym(XK_ESCAPE)
                    .map(|(kc, _)| kc)
                    .unwrap_or(9);
                Ok((conn, root, esc_kc))
            })();

            let (conn, root, esc_keycode) = match init_res {
                Ok(v) => {
                    let _ = ready_tx.send(Ok(()));
                    v
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    unsafe {
                        libc::close(stop_read_fd);
                    }
                    return;
                }
            };

            let x11_fd = conn.stream().as_raw_fd();
            let started = Instant::now();
            let mut last_mouse: Option<(f64, f64)> = None;

            while !stop_clone.load(Ordering::SeqCst) {
                loop {
                    match conn.poll_for_event() {
                        Ok(Some(ev)) => {
                            handle_x11_monitor_event(
                                &conn,
                                root,
                                esc_keycode,
                                &started,
                                &mut last_mouse,
                                &tx,
                                ev,
                            );
                        }
                        Ok(None) => break,
                        Err(_) => {
                            stop_clone.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
                if stop_clone.load(Ordering::SeqCst) {
                    break;
                }

                let mut fds = [
                    libc::pollfd {
                        fd: x11_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: stop_read_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, 250) };
                if rc < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if (fds[1].revents & libc::POLLIN) != 0 {
                    break;
                }
            }

            unsafe {
                libc::close(stop_read_fd);
            }
        })
        .map_err(|e| {
            unsafe {
                libc::close(stop_read_fd);
                libc::close(stop_write_fd);
            }
            CoreError::unavailable("input_monitor_failed", e.to_string())
        })?;

    match ready_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => Ok(InputMonitorHandle {
            stop_flag,
            stop_write_fd: Some(stop_write_fd),
            join_handle: Some(join_handle),
        }),
        Ok(Err(msg)) => {
            let mut h = InputMonitorHandle {
                stop_flag,
                stop_write_fd: Some(stop_write_fd),
                join_handle: Some(join_handle),
            };
            h.stop_and_close();
            Err(CoreError::unavailable("input_monitor_failed", msg))
        }
        Err(_) => {
            let mut h = InputMonitorHandle {
                stop_flag,
                stop_write_fd: Some(stop_write_fd),
                join_handle: Some(join_handle),
            };
            h.stop_and_close();
            Err(CoreError::unavailable(
                "input_monitor_failed",
                "Timed out installing Linux XInput2 monitor",
            ))
        }
    }
}

fn handle_x11_monitor_event(
    conn: &RustConnection,
    root: Window,
    esc_keycode: u8,
    started: &Instant,
    last_mouse: &mut Option<(f64, f64)>,
    tx: &mpsc::UnboundedSender<UserInputEvent>,
    event: Event,
) {
    let ts_ms = started.elapsed().as_millis() as u64;
    match event {
        Event::XinputRawKeyPress(ev) => {
            let kc = ev.detail as u8;
            if let Ok(mut filter) = synthetic_filter().lock()
                && filter.consume_key_press(kc)
            {
                return;
            }
            if kc == esc_keycode {
                let _ = tx.send(UserInputEvent::EscapeKey {
                    timestamp_ms: ts_ms,
                });
            } else {
                let _ = tx.send(UserInputEvent::KeyPress {
                    timestamp_ms: ts_ms,
                });
            }
        }
        Event::XinputRawButtonPress(ev) => {
            let btn = ev.detail as u8;
            if let Ok(mut filter) = synthetic_filter().lock()
                && filter.consume_button_press(btn)
            {
                return;
            }
            // Buttons 1/2/3 are left/middle/right clicks (4..7 are wheel scroll events)
            if matches!(btn, 1..=3) {
                let _ = tx.send(UserInputEvent::MouseClick {
                    timestamp_ms: ts_ms,
                });
            }
        }
        Event::XinputRawMotion(_) => {
            let Ok(Ok(qp)) = conn.query_pointer(root).map(|c| c.reply()) else {
                return;
            };
            let x = f64::from(qp.root_x);
            let y = f64::from(qp.root_y);
            if let Ok(mut filter) = synthetic_filter().lock()
                && filter.is_synthetic_motion(x, y)
            {
                *last_mouse = Some((x, y));
                return;
            }
            if let Some((lx, ly)) = *last_mouse {
                let dx = x - lx;
                let dy = y - ly;
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    let _ = tx.send(UserInputEvent::MouseMoveDelta {
                        dx,
                        dy,
                        timestamp_ms: ts_ms,
                    });
                }
            }
            *last_mouse = Some((x, y));
        }
        _ => {}
    }
}

pub fn uninstall_input_monitor(mut handle: InputMonitorHandle) {
    handle.stop_and_close();
}

// ---------------------------------------------------------------------------
// Keymap lookup & XTest Drive input injection
// ---------------------------------------------------------------------------

struct X11Keymap {
    min_keycode: u8,
    keysyms_per_keycode: usize,
    raw_keysyms: Vec<u32>,
    by_keysym: HashMap<u32, (u8, bool)>,
    shift_keycode: Option<u8>,
}

impl X11Keymap {
    fn lookup_keysym(&self, keysym: u32) -> Option<(u8, bool)> {
        self.by_keysym.get(&keysym).copied()
    }

    fn find_scratch_keycode(&self) -> Option<(u8, Vec<u32>)> {
        if self.keysyms_per_keycode == 0 {
            return None;
        }
        let count = self.raw_keysyms.len() / self.keysyms_per_keycode;
        // Prefer an unused keycode slot from high keycodes downward so normal typing stays intact.
        for idx in (0..count).rev() {
            let start = idx * self.keysyms_per_keycode;
            let row = &self.raw_keysyms[start..start + self.keysyms_per_keycode];
            if row.iter().all(|&ks| ks == 0) {
                let kc = self.min_keycode.saturating_add(idx as u8);
                if kc >= self.min_keycode {
                    return Some((kc, row.to_vec()));
                }
            }
        }
        None
    }
}

fn build_keymap(conn: &RustConnection) -> X11Keymap {
    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let count = max_kc.saturating_sub(min_kc).saturating_add(1);
    let mut by_keysym = HashMap::new();

    let (kpk, raw_keysyms) = match conn
        .get_keyboard_mapping(min_kc, count)
        .ok()
        .and_then(|c| c.reply().ok())
    {
        Some(reply) => {
            let per = usize::from(reply.keysyms_per_keycode);
            if per > 0 {
                // Pass 1: unshifted level (col 0) takes global priority over shifted level (col 1).
                for (idx, chunk) in reply.keysyms.chunks_exact(per).enumerate() {
                    let kc = min_kc.saturating_add(idx as u8);
                    if let Some(&ks0) = chunk.first()
                        && ks0 != 0
                    {
                        by_keysym.entry(ks0).or_insert((kc, false));
                    }
                }
                // Pass 2: shifted level (col 1) fills remaining keysyms not available unshifted.
                for (idx, chunk) in reply.keysyms.chunks_exact(per).enumerate() {
                    let kc = min_kc.saturating_add(idx as u8);
                    if let Some(&ks1) = chunk.get(1)
                        && ks1 != 0
                    {
                        by_keysym.entry(ks1).or_insert((kc, true));
                    }
                }
            }
            (per, reply.keysyms)
        }
        None => (0, Vec::new()),
    };

    let shift_keycode = by_keysym
        .get(&XK_SHIFT_L)
        .or_else(|| by_keysym.get(&XK_SHIFT_R))
        .map(|&(kc, _)| kc);

    X11Keymap {
        min_keycode: min_kc,
        keysyms_per_keycode: kpk,
        raw_keysyms,
        by_keysym,
        shift_keycode,
    }
}

fn map_x11_keysym(key: &str, normalize_letter_case: bool) -> Option<u32> {
    if key == " " {
        return Some(0x0020);
    }
    let trimmed = key.trim();
    if trimmed.len() == 1 {
        let ch = trimmed.chars().next()?;
        if ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u32)) {
            let resolved = if normalize_letter_case && ch.is_ascii_alphabetic() {
                ch.to_ascii_lowercase()
            } else {
                ch
            };
            return Some(resolved as u32);
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "return" | "enter" => Some(XK_RETURN),
        "escape" | "esc" => Some(XK_ESCAPE),
        "tab" => Some(XK_TAB),
        "space" => Some(0x0020),
        "backspace" => Some(XK_BACKSPACE),
        "delete" | "forwarddelete" => Some(XK_DELETE),
        "up" | "arrowup" => Some(XK_UP),
        "down" | "arrowdown" => Some(XK_DOWN),
        "left" | "arrowleft" => Some(XK_LEFT),
        "right" | "arrowright" => Some(XK_RIGHT),
        "home" => Some(XK_HOME),
        "end" => Some(XK_END),
        "pageup" => Some(XK_PAGE_UP),
        "pagedown" => Some(XK_PAGE_DOWN),
        "f1" => Some(XK_F1),
        "f2" => Some(XK_F2),
        "f3" => Some(XK_F3),
        "f4" => Some(XK_F4),
        "f5" => Some(XK_F5),
        "f6" => Some(XK_F6),
        "f7" => Some(XK_F7),
        "f8" => Some(XK_F8),
        "f9" => Some(XK_F9),
        "f10" => Some(XK_F10),
        "f11" => Some(XK_F11),
        "f12" => Some(XK_F12),
        "minus" => Some(b'-' as u32),
        "equal" | "equals" => Some(b'=' as u32),
        _ => None,
    }
}

fn modifier_keycodes(keymap: &X11Keymap, modifiers: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for m in modifiers {
        let sym = match m.trim().to_ascii_lowercase().as_str() {
            "shift" => Some(XK_SHIFT_L),
            "ctrl" | "control" => Some(XK_CONTROL_L),
            "alt" | "opt" | "option" => Some(XK_ALT_L),
            "cmd" | "command" | "meta" | "super" | "win" => Some(XK_SUPER_L),
            _ => None,
        };
        if let Some(ks) = sym
            && let Some((kc, _)) = keymap.lookup_keysym(ks)
            && !out.contains(&kc)
        {
            out.push(kc);
        }
    }
    out
}

fn fake_key(conn: &RustConnection, keycode: u8, press: bool) -> Result<(), CoreError> {
    if press && let Ok(mut filter) = synthetic_filter().lock() {
        filter.expect_key_press(keycode);
    }
    let ev_type = if press {
        xproto::KEY_PRESS_EVENT
    } else {
        xproto::KEY_RELEASE_EVENT
    };
    xtest::fake_input(
        conn,
        ev_type,
        keycode,
        x11rb::CURRENT_TIME,
        x11rb::NONE,
        0,
        0,
        0,
    )
    .map_err(|e| CoreError::unavailable("x11_input_failed", format!("XTest key: {e}")))?;
    Ok(())
}

fn fake_button(conn: &RustConnection, button: u8, press: bool) -> Result<(), CoreError> {
    if press && let Ok(mut filter) = synthetic_filter().lock() {
        filter.expect_button_press(button);
    }
    let ev_type = if press {
        xproto::BUTTON_PRESS_EVENT
    } else {
        xproto::BUTTON_RELEASE_EVENT
    };
    xtest::fake_input(
        conn,
        ev_type,
        button,
        x11rb::CURRENT_TIME,
        x11rb::NONE,
        0,
        0,
        0,
    )
    .map_err(|e| CoreError::unavailable("x11_input_failed", format!("XTest button: {e}")))?;
    Ok(())
}

fn fake_motion(conn: &RustConnection, root: Window, x: f64, y: f64) -> Result<(), CoreError> {
    let ix = x.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
    let iy = y.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
    if let Ok(mut filter) = synthetic_filter().lock() {
        filter.expect_motion(f64::from(ix), f64::from(iy));
    }
    xtest::fake_input(
        conn,
        xproto::MOTION_NOTIFY_EVENT,
        0,
        x11rb::CURRENT_TIME,
        root,
        ix,
        iy,
        0,
    )
    .map_err(|e| CoreError::unavailable("x11_input_failed", format!("XTest motion: {e}")))?;
    Ok(())
}

pub fn drive_move(global_x: f64, global_y: f64) -> Result<(), CoreError> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    fake_motion(&conn, root, global_x, global_y)?;
    x11_sync(&conn);
    Ok(())
}

pub fn drive_click(
    global_x: f64,
    global_y: f64,
    button: &str,
    count: u32,
    modifiers: &[String],
) -> Result<(), CoreError> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let keymap = build_keymap(&conn);
    let mods = modifier_keycodes(&keymap, modifiers);
    let btn: u8 = match button.trim().to_ascii_lowercase().as_str() {
        "right" => 3,
        "middle" => 2,
        _ => 1,
    };

    for &mc in &mods {
        fake_key(&conn, mc, true)?;
    }
    fake_motion(&conn, root, global_x, global_y)?;
    x11_sync(&conn);

    let clicks = count.clamp(1, 3);
    for idx in 0..clicks {
        fake_button(&conn, btn, true)?;
        x11_sync(&conn);
        std::thread::sleep(Duration::from_millis(12));
        fake_button(&conn, btn, false)?;
        x11_sync(&conn);
        if idx + 1 < clicks {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    for &mc in mods.iter().rev() {
        fake_key(&conn, mc, false)?;
    }
    x11_sync(&conn);
    Ok(())
}

pub fn drive_drag(points: &[(f64, f64)], hold_duration_ms: u64) -> Result<(), CoreError> {
    if points.len() < 2 {
        return Err(CoreError::validation(
            "invalid_arguments",
            "drag requires at least 2 points",
        ));
    }
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;

    fake_motion(&conn, root, points[0].0, points[0].1)?;
    fake_button(&conn, 1, true)?;
    x11_sync(&conn);

    if hold_duration_ms > 0 {
        std::thread::sleep(Duration::from_millis(hold_duration_ms.min(5_000)));
    }
    for &(px, py) in &points[1..] {
        fake_motion(&conn, root, px, py)?;
        x11_sync(&conn);
        std::thread::sleep(Duration::from_millis(16));
    }
    fake_button(&conn, 1, false)?;
    x11_sync(&conn);
    Ok(())
}

fn char_to_x11_keysym(ch: char) -> u32 {
    let cp = ch as u32;
    if (0x20..=0x7E).contains(&cp) || (0xA0..=0xFF).contains(&cp) {
        cp
    } else {
        0x0100_0000u32 | cp
    }
}

fn type_unicode_char(conn: &RustConnection, keymap: &X11Keymap, ch: char) -> Result<(), CoreError> {
    let unicode_ks = char_to_x11_keysym(ch);
    let Some((scratch_kc, original_row)) = keymap.find_scratch_keycode() else {
        return Err(CoreError::unavailable(
            "x11_input_failed",
            "No unused X11 keycode available for Unicode character injection",
        ));
    };
    let kpk = keymap.keysyms_per_keycode as u8;
    let mut temp_row = vec![0u32; keymap.keysyms_per_keycode];
    temp_row[0] = unicode_ks;
    if temp_row.len() > 1 {
        temp_row[1] = unicode_ks;
    }

    conn.change_keyboard_mapping(1, scratch_kc, kpk, &temp_row)
        .map_err(|e| CoreError::unavailable("x11_input_failed", format!("X11 keymap bind: {e}")))?;
    x11_sync(conn);
    let res = (|| -> Result<(), CoreError> {
        fake_key(conn, scratch_kc, true)?;
        x11_sync(conn);
        std::thread::sleep(Duration::from_millis(8));
        fake_key(conn, scratch_kc, false)?;
        x11_sync(conn);
        // Allow asynchronous X11 clients to translate the KeyPress before restoring the scratch slot.
        std::thread::sleep(Duration::from_millis(25));
        Ok(())
    })();
    let _ = conn.change_keyboard_mapping(1, scratch_kc, kpk, &original_row);
    x11_sync(conn);
    res
}

pub fn drive_type(text: &str) -> Result<(), CoreError> {
    let (conn, _) = connect_x11()?;
    let keymap = build_keymap(&conn);

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            if let Some((kc, _)) = keymap.lookup_keysym(XK_RETURN) {
                fake_key(&conn, kc, true)?;
                fake_key(&conn, kc, false)?;
                x11_sync(&conn);
            }
            continue;
        }
        if ch == '\n' || ch == '\r' {
            if let Some((kc, _)) = keymap.lookup_keysym(XK_RETURN) {
                fake_key(&conn, kc, true)?;
                fake_key(&conn, kc, false)?;
                x11_sync(&conn);
            }
            continue;
        }
        if ch == '\t' {
            if let Some((kc, _)) = keymap.lookup_keysym(XK_TAB) {
                fake_key(&conn, kc, true)?;
                fake_key(&conn, kc, false)?;
                x11_sync(&conn);
            }
            continue;
        }

        let ks = char_to_x11_keysym(ch);

        if let Some((kc, needs_shift)) = keymap.lookup_keysym(ks) {
            if needs_shift && let Some(sc) = keymap.shift_keycode {
                fake_key(&conn, sc, true)?;
            }
            fake_key(&conn, kc, true)?;
            fake_key(&conn, kc, false)?;
            if needs_shift && let Some(sc) = keymap.shift_keycode {
                fake_key(&conn, sc, false)?;
            }
            x11_sync(&conn);
        } else {
            type_unicode_char(&conn, &keymap, ch)?;
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    Ok(())
}

pub fn drive_key(key: &str, modifiers: &[String]) -> Result<(), CoreError> {
    let (conn, _) = connect_x11()?;
    let keymap = build_keymap(&conn);
    let mut mods = modifier_keycodes(&keymap, modifiers);

    // Match macOS/Windows: letter shortcuts like `drive_key("C", ["ctrl"])` must not add a spurious Shift.
    let normalize_letters = !modifiers.is_empty();
    let keysym = map_x11_keysym(key, normalize_letters).ok_or_else(|| {
        CoreError::validation("invalid_key", format!("Unsupported Linux X11 key '{key}'"))
    })?;
    let Some((kc, needs_shift)) = keymap.lookup_keysym(keysym) else {
        if modifiers.is_empty() && key.chars().count() == 1 {
            return drive_type(key);
        }
        return Err(CoreError::validation(
            "invalid_key",
            format!("Key '{key}' is not mapped in the active X11 keyboard layout"),
        ));
    };

    if needs_shift
        && let Some(sc) = keymap.shift_keycode
        && !mods.contains(&sc)
    {
        mods.push(sc);
    }

    for &mc in &mods {
        fake_key(&conn, mc, true)?;
    }
    fake_key(&conn, kc, true)?;
    x11_sync(&conn);
    std::thread::sleep(Duration::from_millis(12));
    fake_key(&conn, kc, false)?;
    for &mc in mods.iter().rev() {
        fake_key(&conn, mc, false)?;
    }
    x11_sync(&conn);
    Ok(())
}

pub fn drive_scroll(
    global_x: f64,
    global_y: f64,
    direction: &str,
    amount: i32,
) -> Result<(), CoreError> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    fake_motion(&conn, root, global_x, global_y)?;
    x11_sync(&conn);

    let btn: u8 = match direction.trim().to_ascii_lowercase().as_str() {
        "up" => 4,
        "down" => 5,
        "left" => 6,
        "right" => 7,
        _ => 5,
    };
    for _ in 0..amount.clamp(1, 50) {
        fake_button(&conn, btn, true)?;
        fake_button(&conn, btn, false)?;
    }
    x11_sync(&conn);
    Ok(())
}

pub fn release_all_inputs() {
    let Ok((conn, _)) = connect_x11() else {
        return;
    };
    for btn in [1u8, 2, 3] {
        let _ = fake_button(&conn, btn, false);
    }
    let keymap = build_keymap(&conn);
    for ks in [
        XK_SHIFT_L,
        XK_SHIFT_R,
        XK_CONTROL_L,
        XK_CONTROL_R,
        XK_ALT_L,
        XK_ALT_R,
        XK_SUPER_L,
        XK_SUPER_R,
    ] {
        if let Some((kc, _)) = keymap.lookup_keysym(ks) {
            let _ = fake_key(&conn, kc, false);
        }
    }
    x11_sync(&conn);
}

// ---------------------------------------------------------------------------
// Background accessibility controls (explicit `ax_unsupported`, never downgrades)
// ---------------------------------------------------------------------------

pub fn ax_press(
    _global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "Control-level background accessibility is not supported on Linux X11 (use Drive actions instead)",
    ))
}

pub fn ax_focus(
    _global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "Control-level background accessibility is not supported on Linux X11 (use focus_app or Drive actions instead)",
    ))
}

pub fn ax_insert_text(
    _global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
    _text: &str,
    _replace: bool,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "Control-level background accessibility is not supported on Linux X11 (use Drive type instead)",
    ))
}

pub fn list_ax_items(
    _app: Option<&str>,
    _bundle_id: Option<&str>,
    _pid: Option<u32>,
    _max_items: usize,
) -> Result<Vec<AxListItem>, CoreError> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_session_detection_distinguishes_wayland_from_x11() {
        assert!(is_wayland_session(Some("wayland"), None));
        assert!(is_wayland_session(Some("Wayland"), Some("wayland-0")));
        assert!(is_wayland_session(None, Some("wayland-0")));
        assert!(is_wayland_session(Some(""), Some("wayland-1")));
        assert!(!is_wayland_session(Some("x11"), Some("wayland-0")));
        assert!(!is_wayland_session(Some("x11"), None));
        assert!(!is_wayland_session(None, None));
    }

    #[test]
    fn zpixmap_decoder_converts_bgrx_and_rgbx_using_visual_masks() {
        // Little-endian 32-bit BGRX (R=0x00FF0000, G=0x0000FF00, B=0x000000FF)
        let raw_bgrx = [0x11, 0x22, 0x33, 0x00, 0xAA, 0xBB, 0xCC, 0x00];
        let mut rgba = Vec::new();
        decode_zpixmap_to_rgba(
            &raw_bgrx,
            2,
            ZPixmapFormat {
                bpp_bytes: 4,
                msb_first: false,
                red_mask: 0x00FF_0000,
                green_mask: 0x0000_FF00,
                blue_mask: 0x0000_00FF,
            },
            &mut rgba,
        )
        .unwrap();
        assert_eq!(rgba, vec![0x33, 0x22, 0x11, 255, 0xCC, 0xBB, 0xAA, 255]);
    }

    #[test]
    fn synthetic_input_filter_consumes_expected_events_and_passes_real_input() {
        let mut f = SyntheticInputFilter::default();
        f.expect_key_press(38);
        assert!(f.consume_key_press(38));
        // Second press or unrelated Escape key (9) must NOT be filtered!
        assert!(!f.consume_key_press(38));
        assert!(!f.consume_key_press(9));

        f.expect_button_press(1);
        assert!(f.consume_button_press(1));
        assert!(!f.consume_button_press(3));

        f.expect_motion(400.0, 300.0);
        assert!(f.is_synthetic_motion(402.0, 299.0));
        assert!(!f.is_synthetic_motion(402.0, 299.0));
    }

    #[test]
    fn x11_keysym_mapping_covers_alphanumeric_punctuation_and_navigation() {
        assert_eq!(map_x11_keysym("Return", false), Some(XK_RETURN));
        assert_eq!(map_x11_keysym("Esc", false), Some(XK_ESCAPE));
        assert_eq!(map_x11_keysym("F12", false), Some(XK_F12));
        assert_eq!(map_x11_keysym("/", false), Some(b'/' as u32));
        assert_eq!(map_x11_keysym("-", false), Some(b'-' as u32));
        assert_eq!(map_x11_keysym(" ", true), Some(0x0020));
        assert_eq!(map_x11_keysym("C", true), Some(b'c' as u32));
        assert_eq!(map_x11_keysym("C", false), Some(b'C' as u32));
        assert_eq!(map_x11_keysym("a", false), Some(b'a' as u32));
    }

    #[test]
    fn linux_x11_live_display_capture_input_and_monitor_when_display_available() {
        if !is_screen_supported() {
            eprintln!(
                "[Linux-X11] DISPLAY/XTEST unavailable in current env; skipping live X11 test"
            );
            return;
        }

        let perms = check_permissions();
        assert!(perms.screen_recording && perms.accessibility);

        let displays = list_displays().expect("list_displays must succeed on X11");
        assert!(!displays.is_empty());
        let primary = displays.iter().find(|d| d.primary).unwrap_or(&displays[0]);
        eprintln!(
            "[Linux-X11-live] primary display: id={} {}x{}",
            primary.id, primary.bounds.width, primary.bounds.height
        );

        // Create and map a real X11 test window to exercise EWMH/query_tree window listing,
        // inspect_target, list_running_apps, and focus_app against a real viewable window.
        let (win_conn, win_screen_num) = connect_x11().expect("connect X11 for test window");
        let win_screen = &win_conn.setup().roots[win_screen_num];
        let test_win = win_conn.generate_id().expect("generate X11 window id");
        win_conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                test_win,
                win_screen.root,
                40,
                40,
                320,
                200,
                0,
                xproto::WindowClass::INPUT_OUTPUT,
                0,
                &xproto::CreateWindowAux::new().background_pixel(win_screen.white_pixel),
            )
            .expect("create_window must succeed");
        let _ = win_conn.change_property(
            xproto::PropMode::REPLACE,
            test_win,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            8,
            b"BotSeatX11TestWindow".len() as u32,
            b"BotSeatX11TestWindow",
        );
        let _ = win_conn.change_property(
            xproto::PropMode::REPLACE,
            test_win,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            8,
            b"botseat\0BotSeatX11Test".len() as u32,
            b"botseat\0BotSeatX11Test",
        );
        if let Some(atom_pid) = intern_atom(&win_conn, "_NET_WM_PID") {
            let pid_bytes = std::process::id().to_ne_bytes();
            let _ = win_conn.change_property(
                xproto::PropMode::REPLACE,
                test_win,
                atom_pid,
                AtomEnum::CARDINAL,
                32,
                1,
                &pid_bytes,
            );
        }
        win_conn
            .map_window(test_win)
            .expect("map_window must succeed");
        x11_sync(&win_conn);

        let frame = capture_display_rgba(&primary.id).expect("X11 GetImage capture must succeed");
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(
            frame.rgba.len(),
            (frame.width as usize) * (frame.height as usize) * 4
        );

        let windows = list_visible_windows(&primary.id).expect("EWMH window list must succeed");
        let apps = list_running_apps().expect("EWMH running apps must succeed");
        eprintln!(
            "[Linux-X11-live] frame={}x{}, windows={}, apps={}",
            frame.width,
            frame.height,
            windows.len(),
            apps.len()
        );
        assert!(
            windows
                .iter()
                .any(|w| w.window_title.as_deref() == Some("BotSeatX11TestWindow")),
            "list_visible_windows must discover the mapped X11 test window: {windows:?}"
        );
        assert!(
            apps.iter().any(|(_, _, pid)| *pid == std::process::id()),
            "list_running_apps must include our mapped X11 window PID: {apps:?}"
        );
        let inspected = inspect_target(Some((120.0, 120.0)), None)
            .expect("inspect_target must succeed")
            .expect("inspect_target must hit the mapped X11 test window");
        assert_eq!(inspected.title.as_deref(), Some("BotSeatX11TestWindow"));
        focus_app(Some("BotSeatX11TestWindow"), None, Some(std::process::id()))
            .expect("focus_app must succeed on mapped X11 test window");

        // Install XInput2 monitor, inject XTest cursor move/click/key/type, verify zero false takeover
        let (tx, mut rx) = mpsc::unbounded_channel();
        let monitor = install_input_monitor(tx).expect("XInput2 input monitor must install");

        let tx_x = (primary.bounds.x + 120.0).min(primary.bounds.x + primary.bounds.width - 10.0);
        let tx_y = (primary.bounds.y + 120.0).min(primary.bounds.y + primary.bounds.height - 10.0);
        drive_move(tx_x, tx_y).expect("XTest drive_move must succeed");
        drive_click(tx_x, tx_y, "left", 1, &[]).expect("XTest drive_click must succeed");
        drive_key(" ", &["ctrl".to_owned()]).expect("XTest drive_key Ctrl+Space must succeed");
        drive_key("C", &["ctrl".to_owned()]).expect("XTest drive_key Ctrl+C must succeed");
        drive_type("hi").expect("XTest drive_type must succeed");
        release_all_inputs();
        std::thread::sleep(Duration::from_millis(80));

        let mut false_positives = 0usize;
        while rx.try_recv().is_ok() {
            false_positives += 1;
        }
        eprintln!("[Linux-X11-live] XInput2 synthetic-filter false_positives={false_positives}");
        assert_eq!(
            false_positives, 0,
            "XInput2 monitor must filter BotSeat's own XTest injected events"
        );

        // Positive XInput2 delivery check: inject an unfiltered Escape key directly via XTest
        // (bypassing SYNTHETIC_FILTER) and assert the monitor actually delivers EscapeKey!
        let esc_kc = build_keymap(&win_conn)
            .lookup_keysym(XK_ESCAPE)
            .map(|(kc, _)| kc)
            .unwrap_or(9);
        xtest::fake_input(
            &win_conn,
            xproto::KEY_PRESS_EVENT,
            esc_kc,
            x11rb::CURRENT_TIME,
            x11rb::NONE,
            0,
            0,
            0,
        )
        .expect("unfiltered XTest Esc press");
        xtest::fake_input(
            &win_conn,
            xproto::KEY_RELEASE_EVENT,
            esc_kc,
            x11rb::CURRENT_TIME,
            x11rb::NONE,
            0,
            0,
            0,
        )
        .expect("unfiltered XTest Esc release");
        x11_sync(&win_conn);
        std::thread::sleep(Duration::from_millis(80));

        let mut saw_escape = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, UserInputEvent::EscapeKey { .. }) {
                saw_escape = true;
            }
        }
        eprintln!("[Linux-X11-live] XInput2 positive EscapeKey delivery={saw_escape}");
        assert!(
            saw_escape,
            "XInput2 monitor must deliver authentic non-filtered EscapeKey events"
        );

        // Verify Background control actions explicitly return ax_unsupported (never downgrade)
        let ax_err = ax_press(Some((100.0, 100.0)), None).unwrap_err();
        assert_eq!(ax_err.code(), "ax_unsupported");

        uninstall_input_monitor(monitor);
        let _ = win_conn.destroy_window(test_win);
        x11_sync(&win_conn);
    }
}
