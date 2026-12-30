use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

use crate::error::{DesktopError, DesktopResult};
use crate::window::{ensure_main_window, focus_main_window};

pub const NOTIFICATION_THROTTLE_WINDOW: Duration = Duration::from_secs(5);
pub const NOTIFICATION_CLICK_EVENT: &str = "notification:click";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRequest {
    pub channel_id: String,
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub force_when_focused: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDispatchResult {
    pub shown: bool,
    pub suppressed_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationClickPayload {
    pub channel_id: String,
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
}

pub struct NotificationController {
    throttle_window: Duration,
    last_sent: Mutex<HashMap<String, Instant>>,
}

impl Default for NotificationController {
    fn default() -> Self {
        Self::new(NOTIFICATION_THROTTLE_WINDOW)
    }
}

impl NotificationController {
    pub fn new(throttle_window: Duration) -> Self {
        Self {
            throttle_window,
            last_sent: Mutex::new(HashMap::new()),
        }
    }

    /// Evaluates focus state and per-channel 5-second throttle at `now`.
    pub fn try_acquire_slot(
        &self,
        channel_id: &str,
        window_focused: bool,
        force_when_focused: bool,
        now: Instant,
    ) -> NotificationDispatchResult {
        if window_focused && !force_when_focused {
            return NotificationDispatchResult {
                shown: false,
                suppressed_reason: Some("window_focused".to_string()),
            };
        }

        let mut guard = match self.last_sent.lock() {
            Ok(g) => g,
            Err(_) => {
                return NotificationDispatchResult {
                    shown: false,
                    suppressed_reason: Some("lock_error".to_string()),
                };
            }
        };

        if let Some(prev) = guard.get(channel_id) {
            if now.saturating_duration_since(*prev) < self.throttle_window {
                return NotificationDispatchResult {
                    shown: false,
                    suppressed_reason: Some("throttled_5s".to_string()),
                };
            }
        }

        guard.insert(channel_id.to_string(), now);
        NotificationDispatchResult {
            shown: true,
            suppressed_reason: None,
        }
    }

    /// Rolls back a reserved throttle slot when the OS notification delivery fails
    /// so subsequent attempts are not erroneously throttled.
    pub fn release_slot(&self, channel_id: &str) {
        if let Ok(mut guard) = self.last_sent.lock() {
            guard.remove(channel_id);
        }
    }
}

/// Registers the native notification delegate and asks for OS permission early so the
/// first bot message is not lost behind a pending permission prompt.
pub fn install(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    macos::install(app);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

#[tauri::command]
pub async fn notification_show(
    app: AppHandle,
    window: WebviewWindow,
    controller: State<'_, NotificationController>,
    payload: NotificationRequest,
) -> DesktopResult<NotificationDispatchResult> {
    ensure_main_window(&window, "notification_show")?;

    let channel_id = payload.channel_id.trim();
    if channel_id.is_empty() || payload.title.trim().is_empty() {
        return Err(DesktopError::invalid_input(
            "Notification channelId and title are required",
        ));
    }

    let focused = window.is_focused().unwrap_or(false);
    let decision = controller.try_acquire_slot(
        channel_id,
        focused,
        payload.force_when_focused,
        Instant::now(),
    );

    if !decision.shown {
        return Ok(decision);
    }

    // Bundled macOS builds use UNUserNotificationCenter: it reports real authorization and
    // delivery errors, presents banners while BotSeat is frontmost, and routes clicks.
    #[cfg(target_os = "macos")]
    if macos::is_supported() {
        return Ok(match macos::show(&payload, channel_id).await {
            Ok(()) => decision,
            Err(reason) => {
                controller.release_slot(channel_id);
                tracing::warn!(channel_id = %channel_id, reason = %reason, "macOS notification not delivered");
                NotificationDispatchResult {
                    shown: false,
                    suppressed_reason: Some(reason),
                }
            }
        });
    }

    // Fallback (Windows/Linux and unbundled macOS dev runs): `tauri-plugin-notification`.
    let mut builder = app
        .notification()
        .builder()
        .title(&payload.title)
        .body(&payload.body);

    if !channel_id.is_empty() {
        builder = builder.group(channel_id);
    }

    match builder.show() {
        Ok(()) => Ok(NotificationDispatchResult {
            shown: true,
            suppressed_reason: None,
        }),
        Err(err) => {
            controller.release_slot(channel_id);
            tracing::warn!(
                channel_id = %channel_id,
                error = %err,
                "OS desktop notification dispatch failed"
            );
            Ok(NotificationDispatchResult {
                shown: false,
                suppressed_reason: Some(format!("os_dispatch_failed:{err}")),
            })
        }
    }
}

#[tauri::command]
pub fn notification_route_click(
    app: AppHandle,
    window: WebviewWindow,
    payload: NotificationClickPayload,
) -> DesktopResult<()> {
    ensure_main_window(&window, "notification_route_click")?;
    focus_main_window(&app);
    let _ = app.emit(NOTIFICATION_CLICK_EVENT, payload);
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr::NonNull;
    use std::sync::OnceLock;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{ClassType, define_class, msg_send};
    use objc2_foundation::{NSBundle, NSDictionary, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent,
        UNNotification, UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
        UNNotificationRequest, UNNotificationResponse, UNNotificationSettings, UNNotificationSound,
        UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use tauri::{AppHandle, Emitter};

    use super::{NOTIFICATION_CLICK_EVENT, NotificationClickPayload, NotificationRequest};

    static APP: OnceLock<AppHandle> = OnceLock::new();
    static SUPPORTED: OnceLock<bool> = OnceLock::new();

    const KEY_CHANNEL: &str = "channelId";
    const KEY_MESSAGE: &str = "messageId";
    const KEY_THREAD: &str = "threadId";

    /// UNUserNotificationCenter raises an ObjC exception outside a registered `.app`
    /// bundle (e.g. `tauri dev`), so only bundled runs use it.
    pub fn is_supported() -> bool {
        *SUPPORTED.get_or_init(|| {
            let bundle = NSBundle::mainBundle();
            bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app")
        })
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "BotSeatUserNotificationDelegate"]
        struct BotSeatNotificationDelegate;

        unsafe impl NSObjectProtocol for BotSeatNotificationDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for BotSeatNotificationDelegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                // Focus suppression already happened in Rust; anything that reaches the OS
                // must be visible even when BotSeat is the frontmost app.
                completion_handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                completion_handler: &DynBlock<dyn Fn()>,
            ) {
                route_click(response);
                completion_handler.call(());
            }
        }
    );

    pub fn install(app: &AppHandle) {
        let _ = APP.set(app.clone());
        if !is_supported() {
            return;
        }
        let delegate: Retained<BotSeatNotificationDelegate> =
            unsafe { msg_send![BotSeatNotificationDelegate::class(), new] };
        UNUserNotificationCenter::currentNotificationCenter()
            .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The center holds a weak reference; the delegate must live for the whole process.
        std::mem::forget(delegate);
        tauri::async_runtime::spawn(async {
            let granted = ensure_authorized().await;
            tracing::info!(granted, "macOS notification authorization checked");
        });
    }

    fn user_info_string(info: &NSDictionary, key: &str) -> Option<String> {
        let key = NSString::from_str(key);
        let key: &AnyObject = &key;
        info.objectForKey(key)
            .and_then(|value| value.downcast::<NSString>().ok())
            .map(|value| value.to_string())
            .filter(|value| !value.is_empty())
    }

    fn route_click(response: &UNNotificationResponse) {
        let default_action = unsafe { UNNotificationDefaultActionIdentifier };
        if !response.actionIdentifier().isEqualToString(default_action) {
            return;
        }
        let info = response.notification().request().content().userInfo();
        let Some(channel_id) = user_info_string(&info, KEY_CHANNEL) else {
            return;
        };
        let Some(app) = APP.get() else {
            return;
        };
        crate::window::focus_main_window(app);
        let _ = app.emit(
            NOTIFICATION_CLICK_EVENT,
            NotificationClickPayload {
                channel_id,
                message_id: user_info_string(&info, KEY_MESSAGE),
                thread_id: user_info_string(&info, KEY_THREAD),
            },
        );
    }

    async fn authorization_status() -> UNAuthorizationStatus {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        {
            let block = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
                let _ = tx.try_send(unsafe { settings.as_ref() }.authorizationStatus());
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .getNotificationSettingsWithCompletionHandler(&block);
        }
        rx.recv()
            .await
            .unwrap_or(UNAuthorizationStatus::NotDetermined)
    }

    async fn request_authorization() -> bool {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        {
            let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
                let _ = tx.try_send(granted.as_bool());
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert
                        | UNAuthorizationOptions::Sound
                        | UNAuthorizationOptions::Badge,
                    &block,
                );
        }
        rx.recv().await.unwrap_or(false)
    }

    /// Serializes checks so a pending startup prompt and a later dispatch share one request.
    static AUTHORIZATION_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Prompts only while the user has not decided yet; afterwards reflects System Settings.
    async fn ensure_authorized() -> bool {
        let _gate = AUTHORIZATION_GATE.lock().await;
        match authorization_status().await {
            UNAuthorizationStatus::Authorized
            | UNAuthorizationStatus::Provisional
            | UNAuthorizationStatus::Ephemeral => true,
            UNAuthorizationStatus::NotDetermined => request_authorization().await,
            _ => false,
        }
    }

    /// Delivers one notification; the error string matches `suppressedReason` values.
    pub async fn show(payload: &NotificationRequest, channel_id: &str) -> Result<(), String> {
        if !ensure_authorized().await {
            return Err("permission_denied".to_string());
        }

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Option<String>>(1);
        {
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(payload.title.trim()));
            content.setBody(&NSString::from_str(&payload.body));
            content.setThreadIdentifier(&NSString::from_str(channel_id));
            content.setSound(Some(&UNNotificationSound::defaultSound()));

            let mut keys = vec![NSString::from_str(KEY_CHANNEL)];
            let mut values = vec![NSString::from_str(channel_id)];
            for (key, value) in [
                (KEY_MESSAGE, payload.message_id.as_deref()),
                (KEY_THREAD, payload.thread_id.as_deref()),
            ] {
                if let Some(value) = value.filter(|v| !v.is_empty()) {
                    keys.push(NSString::from_str(key));
                    values.push(NSString::from_str(value));
                }
            }
            let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
            let value_refs: Vec<&NSString> = values.iter().map(|v| &**v).collect();
            let info = NSDictionary::<NSString, NSString>::from_slices(&key_refs, &value_refs);
            // userInfo is an untyped property-list dictionary; string keys/values are valid.
            unsafe { content.setUserInfo(&*(Retained::as_ptr(&info) as *const NSDictionary)) };

            let identifier = NSString::from_str(&uuid::Uuid::new_v4().to_string());
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                &identifier,
                &content,
                None,
            );
            let block = RcBlock::new(move |error: *mut NSError| {
                let message =
                    unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
                let _ = tx.try_send(message);
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .addNotificationRequest_withCompletionHandler(&request, Some(&block));
        }

        match rx.recv().await {
            Some(None) => Ok(()),
            Some(Some(err)) => Err(format!("os_dispatch_failed:{err}")),
            None => Err("os_dispatch_failed:interrupted".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_five_second_per_channel_throttle_and_focus_suppression() {
        let ctrl = NotificationController::default();
        let t0 = Instant::now();

        let focused = ctrl.try_acquire_slot("chan-1", true, false, t0);
        assert!(!focused.shown);
        assert_eq!(focused.suppressed_reason.as_deref(), Some("window_focused"));

        let first = ctrl.try_acquire_slot("chan-1", false, false, t0);
        assert!(first.shown);

        let second = ctrl.try_acquire_slot("chan-1", false, false, t0 + Duration::from_secs(3));
        assert!(!second.shown);
        assert_eq!(second.suppressed_reason.as_deref(), Some("throttled_5s"));

        let other = ctrl.try_acquire_slot("chan-2", false, false, t0 + Duration::from_secs(3));
        assert!(other.shown);

        let after = ctrl.try_acquire_slot("chan-1", false, false, t0 + Duration::from_secs(5));
        assert!(after.shown);
    }

    #[test]
    fn releases_throttle_slot_when_os_dispatch_fails() {
        let ctrl = NotificationController::default();
        let t0 = Instant::now();
        assert!(ctrl.try_acquire_slot("chan-err", false, false, t0).shown);
        ctrl.release_slot("chan-err");
        assert!(
            ctrl.try_acquire_slot("chan-err", false, false, t0 + Duration::from_secs(1))
                .shown
        );
    }
}
