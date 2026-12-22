pub mod auth_store;
pub mod botdock;
pub mod durable_send;
pub mod error;
pub mod glass;
pub mod migration;
pub mod notifications;
pub mod prefs;
pub mod screenbot;
pub mod shortcuts;
pub mod window;

use std::time::{Duration, Instant};
use tauri::{Manager, WindowEvent};
use tracing_subscriber::EnvFilter;

pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            window::focus_main_window(app);
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .on_menu_event(|app, event| {
            let _ = botdock::handle_native_menu_action(app, event.id().as_ref());
        })
        .on_window_event(|win, event| {
            if win.label() == window::MAIN_WINDOW_LABEL
                && matches!(
                    event,
                    WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
                )
            {
                screenbot::reset_screenbot_on_main_lifecycle(win.app_handle());
                botdock::reset_botdock_on_main_lifecycle(win.app_handle());
            }
        })
        .setup(|app| {
            let migration_marker = migration::run_startup_migration(app.handle());
            let prefs_store = prefs::PrefsStore::from_app(app.handle());
            let shortcuts_store = shortcuts::ShortcutsStore::from_app(app.handle());
            let notification_controller = notifications::NotificationController::default();
            let durable_send_store = durable_send::DurableSendStore::from_app(app.handle());
            let screenbot_controller = screenbot::ScreenBotController::from_app(app.handle());
            let botdock_controller = botdock::BotDockController::from_app(app.handle());

            if let Some(main_win) = app.get_webview_window(window::MAIN_WINDOW_LABEL) {
                if let Err(err) = glass::apply_window_glass(&main_win, &prefs_store) {
                    tracing::warn!("Initial native glass setup fell back cleanly: {err}");
                }
            }
            app.manage(migration::MigrationState::new(migration_marker));
            app.manage(prefs_store);
            app.manage(shortcuts_store);
            app.manage(notification_controller);
            app.manage(durable_send_store);
            app.manage(screenbot_controller);
            app.manage(botdock_controller);

            // Start OS global shortcut registration, macOS chord/Fn listener, and BotDock drag monitor
            screenbot::sync_global_shortcut(app.handle());
            screenbot::macos_tap::start_macos_chord_listener(app.handle().clone());
            botdock::macos_drag::start_global_drag_monitor(app.handle().clone());
            botdock::windows_drag::start_windows_drag_monitor(app.handle().clone());

            // Low-overhead 30s housekeeper: wakes snoozed BotDock and destroys idle ScreenBot overlay (>2 min)
            let app_handle = app.handle().clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(30));
                    if let Some(sb) = app_handle.try_state::<screenbot::ScreenBotController>() {
                        if sb.should_destroy_idle_window(
                            Instant::now(),
                            Duration::from_secs(screenbot::IDLE_DESTROY_TIMEOUT_SECS),
                        ) {
                            if let Some(win) =
                                app_handle.get_webview_window(window::SCREENBOT_WINDOW_LABEL)
                            {
                                let _ = win.destroy();
                            }
                        }
                    }
                    if let (Some(bd), Some(prefs_state)) = (
                        app_handle.try_state::<botdock::BotDockController>(),
                        app_handle.try_state::<prefs::PrefsStore>(),
                    ) {
                        if let Ok(Some((prev, next))) =
                            bd.check_snooze_wake(botdock::model::now_unix_ms())
                        {
                            botdock::sync_botdock_surface_windows(
                                &app_handle,
                                &prefs_state,
                                next,
                                prev,
                            );
                        }
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            auth_store::auth_store_read,
            auth_store::auth_store_write,
            auth_store::auth_store_clear,
            prefs::desktop_prefs_get,
            prefs::desktop_prefs_set,
            glass::glass_get_capabilities,
            glass::glass_set_enabled,
            glass::glass_sync_regions,
            glass::glass_set_theme,
            migration::migration_get_status,
            shortcuts::shortcuts_get,
            shortcuts::shortcuts_set,
            shortcuts::shortcuts_set_recording,
            notifications::notification_show,
            notifications::notification_route_click,
            durable_send::durable_send_read,
            durable_send::durable_send_write,
            durable_send::durable_send_stage_file,
            durable_send::durable_send_read_staged,
            durable_send::durable_send_discard_staged,
            durable_send::durable_send_prune_orphans,
            screenbot::screenbot_publish_roster,
            screenbot::screenbot_trigger_capture,
            screenbot::screenbot_recapture,
            screenbot::screenbot_get_shot,
            screenbot::screenbot_ready,
            screenbot::screenbot_set_interactive,
            screenbot::screenbot_set_interactive_rect,
            screenbot::screenbot_focus,
            screenbot::screenbot_update_draft,
            screenbot::screenbot_closed,
            screenbot::screenbot_open_chat,
            screenbot::screenbot_transcribe,
            screenbot::screenbot_reply_transcription,
            screenbot::screenbot_send,
            screenbot::screenbot_reply_delivery,
            screenbot::screenbot_shortcut_status,
            screenbot::screenbot_shortcut_set,
            screenbot::screenbot_request_input_monitoring,
            botdock::botdock_publish_state,
            botdock::botdock_set_enabled,
            botdock::botdock_drag_hint,
            botdock::botdock_notify_arrival,
            botdock::botdock_get_state,
            botdock::botdock_resize,
            botdock::botdock_file_hover,
            botdock::botdock_open,
            botdock::botdock_open_goals,
            botdock::botdock_focus_app,
            botdock::botdock_dropped_files,
            botdock::botdock_stage_inline_file,
            botdock::botdock_composer_close,
            botdock::botdock_send,
            botdock::botdock_reply_delivery,
            botdock::botdock_drag_start,
            botdock::botdock_drag_end,
            botdock::botdock_context_menu,
        ])
        .run(tauri::generate_context!())
        .expect("error while running BotSeat desktop application");
}
