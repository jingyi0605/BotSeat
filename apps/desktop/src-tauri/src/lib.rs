pub mod auth_store;
pub mod error;
pub mod glass;
pub mod migration;
pub mod prefs;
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
        .setup(|app| {
            let migration_marker = migration::run_startup_migration(app.handle());
            let prefs_store = prefs::PrefsStore::from_app(app.handle());
            if let Some(main_win) = app.get_webview_window(window::MAIN_WINDOW_LABEL) {
                if let Err(err) = glass::apply_window_glass(&main_win, &prefs_store) {
                    tracing::warn!("Initial native glass setup fell back cleanly: {err}");
                }
            }
            app.manage(migration::MigrationState::new(migration_marker));
            app.manage(prefs_store);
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running BotSeat desktop application");
}
