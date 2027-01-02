pub mod auth_store;
pub mod bot_screen;
pub mod botdock;
pub mod branding;
pub mod chat_drafts;
pub mod deep_link;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod document_job;
pub mod downloader;
pub mod downloads;
pub mod durable_send;
pub mod error;
pub mod glass;
pub mod host_bridge;
pub mod host_screen;
pub mod link_favicons;
pub mod local_deploy;
pub mod location;
pub mod migration;
pub mod notifications;
pub mod open_asset;
pub mod overlay_panel;
pub mod plugin_oauth;
pub mod prefs;
pub mod screenbot;
pub mod shortcuts;
pub mod storage;
pub mod system_settings;
pub mod tailscale;
pub mod traffic_lights;
pub mod tray;
pub mod updater;
pub mod webview_frame_rate;
pub mod window;
pub mod window_state;

use std::time::{Duration, Instant};
use tauri::{Manager, RunEvent, WindowEvent};
use tauri_plugin_deep_link::DeepLinkExt;
use tracing_subscriber::EnvFilter;

pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let mut handled_deep_link = false;
            for arg in args {
                if arg.starts_with("botseat://") {
                    let _ = deep_link::dispatch_deep_link(app, &arg);
                    handled_deep_link = true;
                    break;
                }
            }
            if !handled_deep_link {
                window::focus_main_window(app);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if tray::handle_tray_menu_action(app, id) {
                return;
            }
            let _ = botdock::handle_native_menu_action(app, id);
        })
        .on_window_event(|win, event| {
            if win.label() == window::MAIN_WINDOW_LABEL {
                match event {
                    WindowEvent::Moved(_)
                    | WindowEvent::Resized(_)
                    | WindowEvent::ScaleFactorChanged { .. } => {
                        window_state::record_main_window_change(win.app_handle());
                    }
                    WindowEvent::Focused(true) => {
                        #[cfg(target_os = "macos")]
                        if let Some(mgr) = win
                            .app_handle()
                            .try_state::<host_bridge::DesktopHostBridgeManager>()
                        {
                            mgr.wake_permission_watcher();
                        }
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        window_state::capture_and_flush_now(win.app_handle());
                        if tray::handle_main_close_requested(win.app_handle()) {
                            api.prevent_close();
                        } else {
                            bot_screen::close_all_windows(win.app_handle());
                            screenbot::reset_screenbot_on_main_lifecycle(win.app_handle());
                            botdock::reset_botdock_on_main_lifecycle(win.app_handle());
                        }
                    }
                    WindowEvent::Destroyed => {
                        window_state::flush_now(win.app_handle());
                        bot_screen::close_all_windows(win.app_handle());
                        screenbot::reset_screenbot_on_main_lifecycle(win.app_handle());
                        botdock::reset_botdock_on_main_lifecycle(win.app_handle());
                    }
                    _ => {}
                }
            } else if window::is_bot_screen_window_label(win.label())
                && matches!(
                    event,
                    WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
                )
            {
                bot_screen::handle_window_closed(win.app_handle(), win.label());
            } else if win.label() == window::HOST_SCREEN_CONFIRM_LABEL
                && matches!(
                    event,
                    WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
                )
            {
                if let Some(mgr) = win
                    .app_handle()
                    .try_state::<host_bridge::DesktopHostBridgeManager>()
                {
                    mgr.cancel_active_screen_confirm();
                }
            }
        })
        .setup(|app| {
            let migration_marker = migration::run_startup_migration(app.handle());
            let auth_store = auth_store::AuthStore::from_app(app.handle());
            let prefs_store = prefs::PrefsStore::from_app(app.handle());
            let window_state_store = window_state::WindowStateStore::from_app(app.handle());
            let shortcuts_store = shortcuts::ShortcutsStore::from_app(app.handle());
            let notification_controller = notifications::NotificationController::default();
            let durable_send_store = durable_send::DurableSendStore::from_app(app.handle());
            let chat_drafts_store = chat_drafts::ChatDraftsStore::from_app(app.handle());
            let screenbot_controller = screenbot::ScreenBotController::from_app(app.handle());
            let bot_screen_controller = bot_screen::BotScreenController::default();
            let botdock_controller = botdock::BotDockController::from_app(app.handle());
            let local_deploy_manager = local_deploy::LocalDeployManager::from_app(app.handle());
            let tray_controller = tray::TrayController::default();
            let plugin_oauth = plugin_oauth::DesktopPluginOAuth::default();
            let deep_link_state = deep_link::DeepLinkState::default();
            let updater_state = updater::DesktopUpdaterState::default();
            let host_bridge_manager =
                host_bridge::DesktopHostBridgeManager::from_app(app.handle(), &prefs_store);

            if let Some(main_win) = app.get_webview_window(window::MAIN_WINDOW_LABEL) {
                let start_minimized = std::env::args().any(|a| a == "--minimized");
                let restored_maximized = window_state::restore_main_window_geometry(
                    app.handle(),
                    &main_win,
                    &window_state_store,
                );
                if let Err(err) = glass::apply_window_glass(&main_win, &prefs_store) {
                    tracing::warn!("Initial native glass setup fell back cleanly: {err}");
                }
                webview_frame_rate::unlock_native_refresh_rate(&main_win);
                if let Some(position) = app
                    .config()
                    .app
                    .windows
                    .iter()
                    .find(|w| w.label == window::MAIN_WINDOW_LABEL)
                    .and_then(|w| w.traffic_light_position.as_ref())
                {
                    traffic_lights::keep_traffic_lights_inset(
                        &main_win,
                        position.x,
                        position.y,
                        traffic_lights::MACOS_TITLEBAR_CENTER_Y,
                    );
                }
                // Reveal after geometry & native glass are applied, honoring `--minimized` cleanly.
                window_state::reveal_main_window(
                    &main_win,
                    &window_state_store,
                    restored_maximized,
                    start_minimized,
                );
            }
            app.manage(migration::MigrationState::new(migration_marker));
            app.manage(branding::DesktopBrandingState::default());
            app.manage(auth_store);
            app.manage(prefs_store);
            app.manage(window_state_store);
            app.manage(shortcuts_store);
            app.manage(notification_controller);
            notifications::install(app.handle());
            app.manage(durable_send_store);
            app.manage(chat_drafts_store);
            app.manage(screenbot_controller);
            app.manage(bot_screen_controller);
            app.manage(botdock_controller);
            app.manage(local_deploy_manager);
            app.manage(tray_controller);
            app.manage(plugin_oauth);
            app.manage(deep_link_state);
            app.manage(updater_state);
            updater::spawn_background_update_checks(app.handle().clone());
            app.manage(host_bridge_manager);
            host_bridge::start_macos_permission_watcher(app.handle().clone());

            // Initialize system tray (macOS monochrome template icon / Windows taskbar + shutdown hook)
            tray::init_system_tray(app.handle());

            // Capture any cold-start `botseat://` URL before React mounts + subscribe live deep links
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    if let Err(err) =
                        deep_link::buffer_cold_start_deep_link(app.handle(), url.as_str())
                    {
                        tracing::warn!("Ignored cold-start deep link '{}': {err}", url);
                    }
                }
            }
            let dl_handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    if let Err(err) = deep_link::dispatch_deep_link(&dl_handle, url.as_str()) {
                        tracing::warn!("Ignored deep link '{}': {err}", url);
                    }
                }
            });

            // Start OS global shortcut registration, macOS chord/Fn listener, and BotDock drag monitor
            screenbot::sync_global_shortcut(app.handle());
            screenbot::macos_tap::start_macos_chord_listener(app.handle().clone());
            botdock::macos_drag::start_global_drag_monitor(app.handle().clone());
            botdock::windows_drag::start_windows_drag_monitor(app.handle().clone());
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            document_job::start_runner_ticker(app.handle().clone());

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
            #[cfg(target_os = "macos")]
            tray::tray_set_unread_count,
            branding::branding_apply_chrome,
            branding::branding_reset_chrome,
            branding::branding_get_botdock_state,
            durable_send::durable_send_read,
            durable_send::durable_send_write,
            durable_send::durable_send_stage_file,
            durable_send::durable_send_read_staged,
            durable_send::durable_send_discard_staged,
            durable_send::durable_send_prune_orphans,
            chat_drafts::chat_drafts_read,
            chat_drafts::chat_drafts_write,
            chat_drafts::chat_draft_attachment_write,
            chat_drafts::chat_draft_attachment_read,
            chat_drafts::chat_draft_attachment_delete,
            chat_drafts::chat_draft_attachment_prune,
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
            bot_screen::bot_screen_open,
            bot_screen::bot_screen_list_open,
            bot_screen::bot_screen_update_context,
            bot_screen::bot_screen_close,
            bot_screen::bot_screen_close_all,
            bot_screen::bot_screen_get_state,
            bot_screen::bot_screen_rpc,
            bot_screen::bot_screen_rpc_reply,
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
            botdock::botdock_discard_dropped,
            botdock::botdock_send,
            botdock::botdock_reply_delivery,
            botdock::botdock_drag_start,
            botdock::botdock_drag_end,
            botdock::botdock_context_menu,
            deep_link::deep_link_take_pending,
            local_deploy::local_deploy_status,
            local_deploy::local_deploy_engines,
            local_deploy::local_deploy_drives,
            local_deploy::local_deploy_set_location,
            local_deploy::local_deploy_ensure_cli,
            local_deploy::local_deploy_start,
            local_deploy::local_deploy_cancel,
            local_deploy::local_migrate_discover_local,
            local_deploy::local_migrate_discover_ssh,
            local_deploy::local_migrate_start,
            local_deploy::local_server_enable_wsl,
            local_deploy::local_server_status,
            local_deploy::local_server_containers,
            local_deploy::local_server_lifecycle,
            local_deploy::local_server_restart_service,
            local_deploy::local_server_logs,
            local_deploy::local_server_resources_get,
            local_deploy::local_server_resources_set,
            local_deploy::local_server_proxy_get,
            local_deploy::local_server_proxy_set,
            local_deploy::local_server_proxy_test,
            local_deploy::system_proxy_detect,
            local_deploy::local_server_autostart_get,
            local_deploy::local_server_autostart_set,
            local_deploy::desktop_autostart_get,
            local_deploy::desktop_autostart_set,
            local_deploy::background_prefs_get,
            local_deploy::background_prefs_set,
            local_deploy::local_server_uninstall,
            local_deploy::local_server_export_diagnostics,
            plugin_oauth::open_provider_url,
            plugin_oauth::open_external_url,
            system_settings::system_settings_open,
            #[cfg(target_os = "macos")]
            system_settings::system_microphone_permission,
            system_settings::system_accessibility_status,
            system_settings::system_accessibility_request,
            downloads::save_to_downloads,
            location::host_location_fix,
            plugin_oauth::plugin_oauth_start,
            plugin_oauth::plugin_oauth_cancel,
            updater::desktop_update_status,
            updater::desktop_update_set_track,
            updater::desktop_update_release_notes,
            updater::desktop_update_check,
            updater::desktop_update_download,
            updater::desktop_update_install,
            tailscale::local_server_tailscale_status,
            tailscale::local_server_tailscale_enable,
            tailscale::local_server_tailscale_disable,
            link_favicons::link_favicon_fetch,
            open_asset::open_asset,
            open_asset::asset_applications,
            host_bridge::host_bridge_configure,
            host_bridge::host_bridge_stop,
            host_bridge::host_bridge_status,
            host_bridge::browser_network_sharing_status,
            host_bridge::browser_network_set_sharing,
            host_bridge::host_screen_set_enabled,
            host_bridge::host_screen_request_permission,
            host_bridge::host_messages_set_enabled,
            host_bridge::host_messages_permissions,
            host_bridge::host_messages_request_permission,
            storage::desktop_storage_summary,
            storage::desktop_storage_cleanup,
            host_bridge::host_screen_overlay_ready,
            host_bridge::host_screen_stop,
            host_bridge::host_screen_resume,
            host_bridge::host_screen_confirm_ready,
            host_bridge::host_screen_confirm_respond,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            document_job::document_device_name,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            document_job::run_document_job,
        ])
        .build(tauri::generate_context!())
        .expect("error while building BotSeat desktop application");

    app.run(|app_handle, event| {
        // Floating panels can remain visible after the main window is closed.
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = event {
            window::focus_main_window(app_handle);
        }
        if let RunEvent::ExitRequested { .. } = event {
            window_state::capture_and_flush_now(app_handle);
            bot_screen::close_all_windows(app_handle);
            if let Some(ctrl) = app_handle.try_state::<tray::TrayController>() {
                ctrl.mark_quitting();
            }
            if let Some(hb) = app_handle.try_state::<host_bridge::DesktopHostBridgeManager>() {
                tauri::async_runtime::block_on(hb.stop());
            }
        }
    });
}
