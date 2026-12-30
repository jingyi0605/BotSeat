use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

pub const DISABLE_NATIVE_GLASS_ENV: &str = "BOTSEAT_DISABLE_NATIVE_GLASS";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPrefs {
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default)]
    pub disable_native_glass: bool,
    #[serde(default)]
    pub botdock_enabled: bool,
    #[serde(default)]
    pub stop_service_on_quit: bool,
    #[serde(default)]
    pub tray_close_notified: bool,
    #[serde(default = "default_update_track")]
    pub update_track: String,
    #[serde(default)]
    pub host_screen_enabled: bool,
    #[serde(default)]
    pub host_messages_enabled: bool,
    #[serde(default)]
    pub local_computer_control: std::collections::BTreeMap<String, i64>,
}

fn default_locale() -> String {
    "zh-CN".to_string()
}

fn default_theme() -> String {
    "system".to_string()
}

fn default_accent() -> String {
    "black".to_string()
}

fn default_update_track() -> String {
    "stable".to_string()
}

/// Returns `"beta"` for prerelease app versions (such as `0.1.0-beta.9`) and `"stable"` otherwise.
pub fn default_update_track_for_version(version: &str) -> &'static str {
    let trimmed = version.trim().trim_start_matches(['v', 'V']);
    match semver::Version::parse(trimmed) {
        Ok(ver) if !ver.pre.is_empty() => "beta",
        _ => "stable",
    }
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            locale: default_locale(),
            theme: default_theme(),
            accent: default_accent(),
            disable_native_glass: false,
            botdock_enabled: false,
            stop_service_on_quit: false,
            tray_close_notified: false,
            update_track: default_update_track(),
            host_screen_enabled: false,
            host_messages_enabled: false,
            local_computer_control: Default::default(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPrefsPatch {
    pub locale: Option<String>,
    pub theme: Option<String>,
    pub accent: Option<String>,
    pub disable_native_glass: Option<bool>,
    pub botdock_enabled: Option<bool>,
    pub stop_service_on_quit: Option<bool>,
    pub tray_close_notified: Option<bool>,
    pub update_track: Option<String>,
    pub host_screen_enabled: Option<bool>,
    pub host_messages_enabled: Option<bool>,
    pub local_computer_control: Option<std::collections::BTreeMap<String, i64>>,
}

pub struct PrefsStore {
    path: PathBuf,
    inner: Mutex<DesktopPrefs>,
}

impl PrefsStore {
    pub fn load_or_default(path: PathBuf) -> Self {
        Self::load_or_default_for_version(path, "0.0.0")
    }

    pub fn load_or_default_for_version(path: PathBuf, app_version: &str) -> Self {
        let fallback_track = default_update_track_for_version(app_version);
        let prefs = read_prefs_from_disk(&path, fallback_track).unwrap_or_else(|| DesktopPrefs {
            update_track: fallback_track.to_string(),
            ..DesktopPrefs::default()
        });
        Self {
            path,
            inner: Mutex::new(prefs),
        }
    }

    pub fn from_app(app: &AppHandle) -> Self {
        let base_dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        let version = app.package_info().version.to_string();
        Self::load_or_default_for_version(base_dir.join("desktop-prefs.json"), &version)
    }

    pub fn get(&self) -> DesktopPrefs {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_disable_native_glass(&self, disabled: bool) -> DesktopResult<DesktopPrefs> {
        self.update(DesktopPrefsPatch {
            disable_native_glass: Some(disabled),
            ..Default::default()
        })
    }

    pub fn update(&self, patch: DesktopPrefsPatch) -> DesktopResult<DesktopPrefs> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::storage("Preferences mutex poisoned"))?;

        if let Some(locale) = patch.locale {
            if locale != "zh-CN" && locale != "en-US" {
                return Err(DesktopError::invalid_input("Unsupported locale"));
            }
            guard.locale = locale;
        }
        if let Some(theme) = patch.theme {
            if !matches!(theme.as_str(), "system" | "light" | "dark") {
                return Err(DesktopError::invalid_input("Unsupported theme mode"));
            }
            guard.theme = theme;
        }
        if let Some(accent) = patch.accent {
            if !matches!(accent.as_str(), "black" | "blue" | "purple" | "green") {
                return Err(DesktopError::invalid_input("Unsupported accent color"));
            }
            guard.accent = accent;
        }
        if let Some(disabled) = patch.disable_native_glass {
            guard.disable_native_glass = disabled;
        }
        if let Some(botdock) = patch.botdock_enabled {
            guard.botdock_enabled = botdock;
        }
        if let Some(stop) = patch.stop_service_on_quit {
            guard.stop_service_on_quit = stop;
        }
        if let Some(notified) = patch.tray_close_notified {
            guard.tray_close_notified = notified;
        }
        if let Some(enabled) = patch.host_screen_enabled {
            guard.host_screen_enabled = enabled;
        }
        if let Some(enabled) = patch.host_messages_enabled {
            guard.host_messages_enabled = enabled;
        }
        if let Some(scopes) = patch.local_computer_control {
            guard.local_computer_control = scopes;
        }
        if let Some(track) = patch.update_track {
            if track != "stable" && track != "beta" {
                return Err(DesktopError::invalid_input("Unsupported update track"));
            }
            guard.update_track = track;
        }

        write_prefs_atomic(&self.path, &guard)?;
        Ok(guard.clone())
    }
}

/// Evaluates whether native glass is forced off via environment variable.
pub fn is_native_glass_env_disabled() -> bool {
    parse_truthy_env(std::env::var(DISABLE_NATIVE_GLASS_ENV).ok().as_deref())
}

pub fn parse_truthy_env(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

fn read_prefs_from_disk(path: &Path, fallback_track: &str) -> Option<DesktopPrefs> {
    let raw = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let has_explicit_track = value
        .as_object()
        .and_then(|obj| obj.get("updateTrack"))
        .and_then(serde_json::Value::as_str)
        .is_some();
    let mut prefs: DesktopPrefs = serde_json::from_value(value).ok()?;
    if !has_explicit_track {
        prefs.update_track = fallback_track.to_string();
    }
    Some(prefs)
}

fn write_prefs_atomic(path: &Path, prefs: &DesktopPrefs) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DesktopError::storage(format!("Failed to create prefs dir: {e}")))?;
    }
    let tmp = path.with_extension("json.next");
    let json = serde_json::to_vec_pretty(prefs)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize prefs: {e}")))?;

    fs::write(&tmp, &json)
        .map_err(|e| DesktopError::storage(format!("Failed to write temp prefs: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }

    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit prefs: {e}")))?;
    Ok(())
}

#[tauri::command]
pub fn desktop_prefs_get(
    window: WebviewWindow,
    store: State<'_, PrefsStore>,
) -> DesktopResult<DesktopPrefs> {
    ensure_main_window(&window, "desktop_prefs_get")?;
    Ok(store.get())
}

#[tauri::command]
pub fn desktop_prefs_set(
    window: WebviewWindow,
    store: State<'_, PrefsStore>,
    patch: DesktopPrefsPatch,
) -> DesktopResult<DesktopPrefs> {
    ensure_main_window(&window, "desktop_prefs_set")?;
    store.update(patch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn persists_and_reloads_prefs_atomically() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("desktop-prefs.json");
        let store = PrefsStore::load_or_default(path.clone());

        let updated = store
            .update(DesktopPrefsPatch {
                locale: Some("en-US".into()),
                theme: Some("dark".into()),
                accent: Some("purple".into()),
                disable_native_glass: Some(true),
                local_computer_control: Some([("server/account".into(), 42)].into()),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(updated.locale, "en-US");
        assert_eq!(updated.theme, "dark");
        assert_eq!(updated.accent, "purple");
        assert!(updated.disable_native_glass);
        assert_eq!(updated.local_computer_control["server/account"], 42);

        let reloaded = PrefsStore::load_or_default(path);
        assert_eq!(reloaded.get(), updated);
    }

    #[test]
    fn rejects_invalid_pref_values() {
        let dir = tempdir().unwrap();
        let store = PrefsStore::load_or_default(dir.path().join("desktop-prefs.json"));
        let err = store
            .update(DesktopPrefsPatch {
                accent: Some("neon-pink".into()),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(err.code, "INVALID_INPUT");
    }

    #[test]
    fn parses_disable_native_glass_env_flags() {
        assert!(parse_truthy_env(Some("1")));
        assert!(parse_truthy_env(Some("true")));
        assert!(parse_truthy_env(Some(" YES ")));
        assert!(!parse_truthy_env(Some("0")));
        assert!(!parse_truthy_env(Some("false")));
        assert!(!parse_truthy_env(None));
    }

    #[test]
    fn defaults_update_track_to_beta_for_prerelease_versions() {
        assert_eq!(default_update_track_for_version("0.1.0-beta.9"), "beta");
        assert_eq!(default_update_track_for_version("v0.1.0-rc.1"), "beta");
        assert_eq!(default_update_track_for_version("0.1.0"), "stable");
        assert_eq!(default_update_track_for_version("invalid"), "stable");

        let dir = tempdir().unwrap();

        let missing = dir.path().join("missing-prefs.json");
        let beta_store = PrefsStore::load_or_default_for_version(missing, "0.1.0-beta.9");
        assert_eq!(beta_store.get().update_track, "beta");

        let stable_store = PrefsStore::load_or_default_for_version(
            dir.path().join("stable-missing.json"),
            "0.1.0",
        );
        assert_eq!(stable_store.get().update_track, "stable");

        let without_track = dir.path().join("legacy-prefs.json");
        fs::write(&without_track, r#"{"locale":"en-US"}"#).unwrap();
        let migrated = PrefsStore::load_or_default_for_version(without_track, "0.1.0-beta.9");
        assert_eq!(migrated.get().locale, "en-US");
        assert_eq!(migrated.get().update_track, "beta");

        let explicit_stable = dir.path().join("explicit-stable.json");
        fs::write(&explicit_stable, r#"{"updateTrack":"stable"}"#).unwrap();
        let preserved = PrefsStore::load_or_default_for_version(explicit_stable, "0.1.0-beta.9");
        assert_eq!(preserved.get().update_track, "stable");
    }
}
