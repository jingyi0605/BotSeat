pub mod auth_store;
pub mod durable_send;
pub mod error;
pub mod glass;
pub mod migration;
pub mod notifications;
pub mod prefs;
pub mod shortcuts;
pub mod window;

use tauri::Manager;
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
        .setup(|app| {
            let migration_marker = migration::run_startup_migration(app.handle());
            let prefs_store = prefs::PrefsStore::from_app(app.handle());
            let shortcuts_store = shortcuts::ShortcutsStore::from_app(app.handle());
            let notification_controller = notifications::NotificationController::default();
            let durable_send_store = durable_send::DurableSendStore::from_app(app.handle());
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running BotSeat desktop application");
}
