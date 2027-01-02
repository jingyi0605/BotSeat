use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::error::{DesktopError, DesktopResult};
use crate::glass::{self, GlassThemeMode};
use crate::traffic_lights;
use crate::webview_frame_rate;
use crate::window::{
    BOT_SCREEN_WINDOW_PREFIX, MAIN_WINDOW_LABEL, ensure_bot_screen_window, ensure_main_window,
    is_bot_screen_window_label,
};

pub const EVENT_BOT_SCREEN_STATE: &str = "bot-screen:state";
pub const EVENT_BOT_SCREEN_RPC_REQUEST: &str = "bot-screen:rpc-request";
pub const EVENT_BOT_SCREEN_WINDOWS_CHANGED: &str = "bot-screen:windows-changed";
pub const EVENT_BOT_SCREEN_CLOSED: &str = "bot-screen:closed";

const DEFAULT_WINDOW_WIDTH: f64 = 1120.0;
const DEFAULT_WINDOW_HEIGHT: f64 = 744.0;
const MIN_WINDOW_WIDTH: f64 = 640.0;
const MIN_WINDOW_HEIGHT: f64 = 444.0;
const RPC_TIMEOUT_SECS: u64 = 20;

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenPolicySnapshot {
    #[serde(default = "default_true")]
    pub allow_view: bool,
    #[serde(default = "default_true")]
    pub allow_takeover: bool,
    #[serde(default = "default_true")]
    pub allow_clipboard_copy: bool,
    #[serde(default = "default_true")]
    pub allow_clipboard_paste: bool,
}

impl Default for BotScreenPolicySnapshot {
    fn default() -> Self {
        Self {
            allow_view: true,
            allow_takeover: true,
            allow_clipboard_copy: true,
            allow_clipboard_paste: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenOpenRequest {
    pub bot_id: String,
    pub bot_name: String,
    pub locale: String,
    pub appearance: String,
    pub accent: String,
    pub enterprise_paused: bool,
    pub base_url: String,
    pub supports_clipboard: bool,
    #[serde(default)]
    pub policy: BotScreenPolicySnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenContextUpdate {
    pub locale: String,
    pub appearance: String,
    pub accent: String,
    pub enterprise_paused: bool,
    pub base_url: String,
    pub supports_clipboard: bool,
    #[serde(default)]
    pub policy: BotScreenPolicySnapshot,
    #[serde(default)]
    pub bot_names: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenWindowState {
    pub window_label: String,
    pub bot_id: String,
    pub bot_name: String,
    pub locale: String,
    pub appearance: String,
    pub accent: String,
    pub enterprise_paused: bool,
    pub base_url: String,
    pub supports_clipboard: bool,
    #[serde(default)]
    pub policy: BotScreenPolicySnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenRpcRequest {
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenRpcForwardEvent {
    pub request_id: String,
    pub window_label: String,
    pub bot_id: String,
    pub method: String,
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenRpcErrorPayload {
    pub message: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub status: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenRpcReply {
    pub request_id: String,
    pub ok: bool,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub error: Option<BotScreenRpcErrorPayload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotScreenClosedEvent {
    pub window_label: String,
    pub bot_id: String,
}

struct PendingRpc {
    window_label: String,
    tx: oneshot::Sender<BotScreenRpcReply>,
}

#[derive(Default)]
struct BotScreenStateInner {
    windows: BTreeMap<String, BotScreenWindowState>,
    opening_labels: BTreeSet<String>,
    pending_rpcs: BTreeMap<String, PendingRpc>,
    shared_context: Option<BotScreenContextUpdate>,
}

#[derive(Default)]
pub struct BotScreenController {
    inner: Mutex<BotScreenStateInner>,
}

/// Deterministic, Tauri-safe window label matching the `bot-screen-*` capability pattern.
pub fn window_label_for_bot(bot_id: &str) -> String {
    let digest = Sha256::digest(bot_id.as_bytes());
    let suffix = hex::encode(&digest[..8]);
    format!("{BOT_SCREEN_WINDOW_PREFIX}{suffix}")
}

fn format_window_title(bot_name: &str, locale: &str) -> String {
    let name = bot_name.trim();
    if locale.starts_with("en") {
        if name.is_empty() {
            "Bot Screen".to_string()
        } else {
            format!("{name}'s screen")
        }
    } else if name.is_empty() {
        "机器人屏幕".to_string()
    } else {
        format!("{name}的屏幕")
    }
}

fn parse_theme_mode(appearance: &str) -> GlassThemeMode {
    match appearance {
        "dark" => GlassThemeMode::Dark,
        "light" => GlassThemeMode::Light,
        _ => GlassThemeMode::System,
    }
}

fn is_allowed_rpc_method(method: &str) -> bool {
    matches!(
        method,
        "issueVncTicket" | "setScreenTakeover" | "screenClipboard"
    )
}

fn collect_open_bot_ids(inner: &BotScreenStateInner) -> Vec<String> {
    inner.windows.values().map(|w| w.bot_id.clone()).collect()
}

fn emit_open_windows_changed(app: &AppHandle, bot_ids: Vec<String>) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, EVENT_BOT_SCREEN_WINDOWS_CHANGED, bot_ids);
}

/// Called from `on_window_event` when any `bot-screen-*` window closes or is destroyed.
/// Idempotent so receiving both `CloseRequested` and `Destroyed` only emits once.
pub fn handle_window_closed(app: &AppHandle, label: &str) {
    let Some(controller) = app.try_state::<BotScreenController>() else {
        return;
    };

    let (removed, remaining_bot_ids, orphaned_rpcs) = {
        let mut inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.opening_labels.remove(label);
        let removed = inner.windows.remove(label);
        let orphaned_keys: Vec<String> = inner
            .pending_rpcs
            .iter()
            .filter_map(|(req_id, entry)| {
                if entry.window_label == label {
                    Some(req_id.clone())
                } else {
                    None
                }
            })
            .collect();
        let mut orphaned = Vec::with_capacity(orphaned_keys.len());
        for key in orphaned_keys {
            if let Some(entry) = inner.pending_rpcs.remove(&key) {
                orphaned.push((key, entry));
            }
        }
        let remaining = collect_open_bot_ids(&inner);
        (removed, remaining, orphaned)
    };

    for (request_id, entry) in orphaned_rpcs {
        let _ = entry.tx.send(BotScreenRpcReply {
            request_id,
            ok: false,
            data: serde_json::Value::Null,
            error: Some(BotScreenRpcErrorPayload {
                message: "Standalone screen window closed".to_string(),
                code: Some("window_closed".to_string()),
                status: None,
            }),
        });
    }

    traffic_lights::release_traffic_lights_inset(app, label);

    if let Some(removed) = removed {
        let _ = app.emit_to(
            MAIN_WINDOW_LABEL,
            EVENT_BOT_SCREEN_CLOSED,
            BotScreenClosedEvent {
                window_label: label.to_string(),
                bot_id: removed.bot_id,
            },
        );
        emit_open_windows_changed(app, remaining_bot_ids);
    }
}

/// Closes all open standalone robot screen windows (e.g. on sign-out, space switch, or app quit).
pub fn close_all_windows(app: &AppHandle) {
    let mut labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|label| is_bot_screen_window_label(label))
        .cloned()
        .collect();

    if let Some(controller) = app.try_state::<BotScreenController>() {
        let inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for label in inner.windows.keys() {
            if !labels.contains(label) {
                labels.push(label.clone());
            }
        }
    }

    for label in labels {
        handle_window_closed(app, &label);
        if let Some(win) = app.get_webview_window(&label) {
            let _ = win.destroy();
        }
    }
}

#[tauri::command]
pub fn bot_screen_open(
    app: AppHandle,
    window: WebviewWindow,
    controller: State<'_, BotScreenController>,
    request: BotScreenOpenRequest,
) -> DesktopResult<String> {
    ensure_main_window(&window, "bot_screen_open")?;
    let bot_id = request.bot_id.trim();
    if bot_id.is_empty() {
        return Err(DesktopError::invalid_input("botId is required"));
    }

    let label = window_label_for_bot(bot_id);

    enum OpenAction {
        FocusExisting {
            state: BotScreenWindowState,
            open_bot_ids: Vec<String>,
        },
        AlreadyOpening {
            open_bot_ids: Vec<String>,
        },
        BuildNew {
            state: BotScreenWindowState,
            open_bot_ids: Vec<String>,
        },
    }

    let existing_window = app.get_webview_window(&label);

    let action = {
        let mut inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut state = BotScreenWindowState {
            window_label: label.clone(),
            bot_id: bot_id.to_string(),
            bot_name: request.bot_name,
            locale: request.locale,
            appearance: request.appearance,
            accent: request.accent,
            enterprise_paused: request.enterprise_paused,
            base_url: request.base_url,
            supports_clipboard: request.supports_clipboard,
            policy: request.policy,
        };
        // Prefer the authoritative main-window context so `"system"` appearance mode and
        // live policy/bot-name updates are preserved when opening or re-focusing a window.
        if let Some(ctx) = inner.shared_context.as_ref() {
            state.locale = ctx.locale.clone();
            state.appearance = ctx.appearance.clone();
            state.accent = ctx.accent.clone();
            state.enterprise_paused = ctx.enterprise_paused;
            state.base_url = ctx.base_url.clone();
            state.supports_clipboard = ctx.supports_clipboard;
            state.policy = ctx.policy.clone();
            if let Some(name) = ctx.bot_names.get(&state.bot_id) {
                state.bot_name = name.clone();
            }
        }

        inner.windows.insert(label.clone(), state.clone());
        let open_bot_ids = collect_open_bot_ids(&inner);

        if existing_window.is_some() {
            OpenAction::FocusExisting {
                state,
                open_bot_ids,
            }
        } else if !inner.opening_labels.insert(label.clone()) {
            OpenAction::AlreadyOpening { open_bot_ids }
        } else {
            OpenAction::BuildNew {
                state,
                open_bot_ids,
            }
        }
    };

    match action {
        OpenAction::FocusExisting {
            state,
            open_bot_ids,
        } => {
            if let Some(existing) = existing_window {
                let title = format_window_title(&state.bot_name, &state.locale);
                let _ = existing.set_title(&title);
                let _ = glass::apply_window_theme(&existing, parse_theme_mode(&state.appearance));
                let _ = existing.emit(EVENT_BOT_SCREEN_STATE, &state);
                let _ = existing.unminimize();
                let _ = existing.show();
                let _ = existing.set_focus();
            }
            emit_open_windows_changed(&app, open_bot_ids);
            Ok(label)
        }
        OpenAction::AlreadyOpening { open_bot_ids } => {
            emit_open_windows_changed(&app, open_bot_ids);
            Ok(label)
        }
        OpenAction::BuildNew {
            state,
            open_bot_ids,
        } => {
            let title = format_window_title(&state.bot_name, &state.locale);
            let mut builder = WebviewWindowBuilder::new(
                &app,
                label.clone(),
                WebviewUrl::App("bot-screen.html".into()),
            )
            .title(&title)
            .inner_size(DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT)
            .min_inner_size(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)
            .resizable(true)
            .decorations(true)
            .center()
            .visible(true)
            .focused(true)
            .disable_drag_drop_handler();

            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true)
                    .traffic_light_position(tauri::LogicalPosition::new(16.0, 24.0));
            }

            let created = match builder.build() {
                Ok(win) => {
                    let mut inner = controller
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.opening_labels.remove(&label);
                    win
                }
                Err(err) => {
                    let fallback = app.get_webview_window(&label);
                    {
                        let mut inner = controller
                            .inner
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        inner.opening_labels.remove(&label);
                        if fallback.is_none() {
                            inner.windows.remove(&label);
                        }
                    }
                    if let Some(existing) = fallback {
                        let _ = existing.unminimize();
                        let _ = existing.show();
                        let _ = existing.set_focus();
                        emit_open_windows_changed(&app, open_bot_ids);
                        return Ok(label);
                    }
                    return Err(DesktopError::internal(format!(
                        "Failed to open standalone bot screen window: {err}"
                    )));
                }
            };

            webview_frame_rate::unlock_native_refresh_rate(&created);
            let _ = glass::apply_window_theme(&created, parse_theme_mode(&state.appearance));
            #[cfg(target_os = "macos")]
            traffic_lights::keep_traffic_lights_inset(
                &created,
                16.0,
                24.0,
                traffic_lights::MACOS_TITLEBAR_CENTER_Y,
            );

            emit_open_windows_changed(&app, open_bot_ids);
            Ok(label)
        }
    }
}

#[tauri::command]
pub fn bot_screen_list_open(
    app: AppHandle,
    window: WebviewWindow,
    controller: State<'_, BotScreenController>,
) -> DesktopResult<Vec<String>> {
    ensure_main_window(&window, "bot_screen_list_open")?;
    let candidate_labels: Vec<String> = {
        let inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .windows
            .keys()
            .filter(|label| !inner.opening_labels.contains(*label))
            .cloned()
            .collect()
    };

    let missing_labels: Vec<String> = candidate_labels
        .into_iter()
        .filter(|label| app.get_webview_window(label).is_none())
        .collect();

    let mut inner = controller
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for label in missing_labels {
        if !inner.opening_labels.contains(&label) {
            inner.windows.remove(&label);
        }
    }
    Ok(collect_open_bot_ids(&inner))
}

#[tauri::command]
pub fn bot_screen_update_context(
    app: AppHandle,
    window: WebviewWindow,
    controller: State<'_, BotScreenController>,
    update: BotScreenContextUpdate,
) -> DesktopResult<()> {
    ensure_main_window(&window, "bot_screen_update_context")?;

    let updated_states: Vec<BotScreenWindowState> = {
        let mut inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut snapshots = Vec::with_capacity(inner.windows.len());
        for state in inner.windows.values_mut() {
            state.locale = update.locale.clone();
            state.appearance = update.appearance.clone();
            state.accent = update.accent.clone();
            state.enterprise_paused = update.enterprise_paused;
            state.base_url = update.base_url.clone();
            state.supports_clipboard = update.supports_clipboard;
            state.policy = update.policy.clone();
            if let Some(name) = update.bot_names.get(&state.bot_id) {
                state.bot_name = name.clone();
            }
            snapshots.push(state.clone());
        }
        inner.shared_context = Some(update);
        snapshots
    };

    for state in updated_states {
        if let Some(win) = app.get_webview_window(&state.window_label) {
            let title = format_window_title(&state.bot_name, &state.locale);
            let _ = win.set_title(&title);
            let _ = glass::apply_window_theme(&win, parse_theme_mode(&state.appearance));
            let _ = win.emit(EVENT_BOT_SCREEN_STATE, &state);
        }
    }

    Ok(())
}

#[tauri::command]
pub fn bot_screen_close(
    app: AppHandle,
    window: WebviewWindow,
    bot_id: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "bot_screen_close")?;
    let label = window_label_for_bot(bot_id.trim());
    handle_window_closed(&app, &label);
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.destroy();
    }
    Ok(())
}

#[tauri::command]
pub fn bot_screen_close_all(app: AppHandle, window: WebviewWindow) -> DesktopResult<()> {
    ensure_main_window(&window, "bot_screen_close_all")?;
    close_all_windows(&app);
    Ok(())
}

#[tauri::command]
pub fn bot_screen_get_state(
    window: WebviewWindow,
    controller: State<'_, BotScreenController>,
) -> DesktopResult<Option<BotScreenWindowState>> {
    ensure_bot_screen_window(&window, "bot_screen_get_state")?;
    let inner = controller
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Ok(inner.windows.get(window.label()).cloned())
}

#[tauri::command]
pub async fn bot_screen_rpc(
    app: AppHandle,
    window: WebviewWindow,
    controller: State<'_, BotScreenController>,
    request: BotScreenRpcRequest,
) -> DesktopResult<BotScreenRpcReply> {
    ensure_bot_screen_window(&window, "bot_screen_rpc")?;
    if !is_allowed_rpc_method(&request.method) {
        return Err(DesktopError::invalid_input(format!(
            "Unsupported bot_screen_rpc method '{}'",
            request.method
        )));
    }

    let window_label = window.label().to_string();
    let request_id = Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();

    let bot_id = {
        let mut inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = inner.windows.get(&window_label) else {
            return Err(DesktopError::invalid_input(
                "Standalone bot screen window session is not registered",
            ));
        };
        let bot_id = state.bot_id.clone();
        inner.pending_rpcs.insert(
            request_id.clone(),
            PendingRpc {
                window_label: window_label.clone(),
                tx,
            },
        );
        bot_id
    };

    let forward = BotScreenRpcForwardEvent {
        request_id: request_id.clone(),
        window_label,
        bot_id,
        method: request.method,
        params: request.params,
    };

    if let Err(err) = app.emit_to(MAIN_WINDOW_LABEL, EVENT_BOT_SCREEN_RPC_REQUEST, &forward) {
        let mut inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.pending_rpcs.remove(&request_id);
        return Err(DesktopError::internal(format!(
            "Failed to forward RPC to main window: {err}"
        )));
    }

    match tokio::time::timeout(Duration::from_secs(RPC_TIMEOUT_SECS), rx).await {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(_)) => Ok(BotScreenRpcReply {
            request_id,
            ok: false,
            data: serde_json::Value::Null,
            error: Some(BotScreenRpcErrorPayload {
                message: "Main window canceled the request".to_string(),
                code: Some("rpc_canceled".to_string()),
                status: None,
            }),
        }),
        Err(_) => {
            let mut inner = controller
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.pending_rpcs.remove(&request_id);
            Ok(BotScreenRpcReply {
                request_id,
                ok: false,
                data: serde_json::Value::Null,
                error: Some(BotScreenRpcErrorPayload {
                    message: "Timed out waiting for main window response".to_string(),
                    code: Some("rpc_timeout".to_string()),
                    status: Some(504),
                }),
            })
        }
    }
}

#[tauri::command]
pub fn bot_screen_rpc_reply(
    window: WebviewWindow,
    controller: State<'_, BotScreenController>,
    reply: BotScreenRpcReply,
) -> DesktopResult<()> {
    ensure_main_window(&window, "bot_screen_rpc_reply")?;
    let entry = {
        let mut inner = controller
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.pending_rpcs.remove(&reply.request_id)
    };
    if let Some(entry) = entry {
        let _ = entry.tx.send(reply);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_deterministic_capability_matching_labels() {
        let a1 = window_label_for_bot("bot-duoduo");
        let a2 = window_label_for_bot("bot-duoduo");
        let b = window_label_for_bot("bot-atlas");

        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        assert!(is_bot_screen_window_label(&a1));
        assert!(a1.starts_with(BOT_SCREEN_WINDOW_PREFIX));
        assert_eq!(a1.len(), BOT_SCREEN_WINDOW_PREFIX.len() + 16);
    }

    #[test]
    fn formats_localized_window_titles() {
        assert_eq!(format_window_title("哆哆", "zh-CN"), "哆哆的屏幕");
        assert_eq!(format_window_title("Atlas", "en-US"), "Atlas's screen");
        assert_eq!(format_window_title("  ", "zh-CN"), "机器人屏幕");
        assert_eq!(format_window_title("", "en-US"), "Bot Screen");
    }

    #[test]
    fn validates_allowed_rpc_methods_and_default_policy() {
        assert!(is_allowed_rpc_method("issueVncTicket"));
        assert!(is_allowed_rpc_method("setScreenTakeover"));
        assert!(is_allowed_rpc_method("screenClipboard"));
        assert!(!is_allowed_rpc_method("auth_store_read"));
        assert!(!is_allowed_rpc_method(""));

        let policy: BotScreenPolicySnapshot = serde_json::from_str("{}").unwrap();
        assert_eq!(policy, BotScreenPolicySnapshot::default());
        assert!(policy.allow_view);
        assert!(policy.allow_takeover);
        assert!(policy.allow_clipboard_copy);
        assert!(policy.allow_clipboard_paste);
    }
}
