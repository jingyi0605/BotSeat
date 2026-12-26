use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutPlatform {
    MacOs,
    Windows,
    Linux,
}

impl ShortcutPlatform {
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardShortcutsView {
    pub bindings: BTreeMap<String, String>,
    pub screenbot_shortcut: String,
    pub recording: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedShortcuts {
    #[serde(default = "default_bindings")]
    bindings: BTreeMap<String, String>,
    #[serde(default = "default_screenbot_shortcut")]
    screenbot_shortcut: String,
}

impl Default for PersistedShortcuts {
    fn default() -> Self {
        Self {
            bindings: default_bindings(),
            screenbot_shortcut: default_screenbot_shortcut(),
        }
    }
}

pub fn default_bindings() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("globalSearch".to_string(), "CmdOrCtrl+K".to_string());
    map.insert("toggleSidebar".to_string(), "CmdOrCtrl+\\".to_string());
    map.insert(
        "toggleInspector".to_string(),
        "CmdOrCtrl+Shift+I".to_string(),
    );
    map.insert("quickCapture".to_string(), "CmdOrCtrl+Shift+G".to_string());
    map.insert("newChat".to_string(), "CmdOrCtrl+N".to_string());
    map.insert("openSettings".to_string(), "CmdOrCtrl+,".to_string());
    map.insert(
        "stopActiveBranch".to_string(),
        "CmdOrCtrl+Shift+.".to_string(),
    );
    map.insert("dictation".to_string(), "CmdOrCtrl+Shift+D".to_string());
    map.insert("prevBot".to_string(), "CmdOrCtrl+[".to_string());
    map.insert("nextBot".to_string(), "CmdOrCtrl+]".to_string());
    map
}

pub fn default_screenbot_shortcut() -> String {
    #[cfg(target_os = "macos")]
    {
        "DoubleCommand".to_string()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl+Shift+2".to_string()
    }
}

/// Canonical binding value for the standalone macOS Fn (🌐) key.
pub const FN_BINDING: &str = "Fn";

const KNOWN_ACTIONS: &[&str] = &[
    "globalSearch",
    "toggleSidebar",
    "toggleInspector",
    "quickCapture",
    "newChat",
    "openSettings",
    "stopActiveBranch",
    "dictation",
    "prevBot",
    "nextBot",
    "screenbot",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedShortcut {
    cmd: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
    key: String,
}

fn parse_shortcut(raw: &str, platform: ShortcutPlatform) -> Result<ParsedShortcut, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Shortcut binding cannot be empty".to_string());
    }
    if trimmed.eq_ignore_ascii_case("DoubleCommand") {
        return Ok(ParsedShortcut {
            cmd: true,
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key: "DOUBLE_COMMAND".to_string(),
        });
    }
    if trimmed.eq_ignore_ascii_case("DoubleOption") {
        return Ok(ParsedShortcut {
            cmd: false,
            ctrl: false,
            alt: true,
            shift: false,
            meta: false,
            key: "DOUBLE_OPTION".to_string(),
        });
    }
    if trimmed.eq_ignore_ascii_case("DoubleShift") {
        return Ok(ParsedShortcut {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: true,
            meta: false,
            key: "DOUBLE_SHIFT".to_string(),
        });
    }
    if trimmed.eq_ignore_ascii_case("DoubleControl") {
        return Ok(ParsedShortcut {
            cmd: false,
            ctrl: true,
            alt: false,
            shift: false,
            meta: false,
            key: "DOUBLE_CONTROL".to_string(),
        });
    }

    let mut cmd = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key: Option<String> = None;

    for part in trimmed.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "cmdorctrl" | "commandorcontrol" => match platform {
                ShortcutPlatform::MacOs => cmd = true,
                ShortcutPlatform::Windows | ShortcutPlatform::Linux => ctrl = true,
            },
            "cmd" | "command" => cmd = true,
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "super" | "win" | "meta" => meta = true,
            other => {
                if key.is_some() {
                    return Err("Shortcut must contain exactly one primary key".to_string());
                }
                key = Some(normalize_primary_key(other));
            }
        }
    }

    let primary = key.ok_or_else(|| "Shortcut must specify a primary key".to_string())?;
    if !(cmd || ctrl || alt || meta || is_function_key(&primary)) {
        return Err("Shortcut must include a modifier key (Cmd/Ctrl/Alt)".to_string());
    }

    Ok(ParsedShortcut {
        cmd,
        ctrl,
        alt,
        shift,
        meta,
        key: primary,
    })
}

fn normalize_primary_key(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "esc" | "escape" => "Escape".to_string(),
        "space" | " " => "Space".to_string(),
        "tab" => "Tab".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "comma" => ",".to_string(),
        "period" => ".".to_string(),
        "backslash" => "\\".to_string(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other => other.to_ascii_uppercase(),
    }
}

fn is_function_key(key: &str) -> bool {
    key.starts_with('F')
        && key.len() >= 2
        && key[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
}

fn canonical_string(parsed: &ParsedShortcut, platform: ShortcutPlatform) -> String {
    match parsed.key.as_str() {
        "DOUBLE_COMMAND" => return "DoubleCommand".to_string(),
        "DOUBLE_OPTION" => return "DoubleOption".to_string(),
        "DOUBLE_SHIFT" => return "DoubleShift".to_string(),
        "DOUBLE_CONTROL" => return "DoubleControl".to_string(),
        _ => {}
    }
    let mut parts = Vec::new();
    match platform {
        ShortcutPlatform::MacOs => {
            if parsed.cmd {
                parts.push("Cmd");
            }
            if parsed.ctrl {
                parts.push("Ctrl");
            }
            if parsed.alt {
                parts.push("Alt");
            }
            if parsed.shift {
                parts.push("Shift");
            }
            if parsed.meta {
                parts.push("Super");
            }
        }
        ShortcutPlatform::Windows | ShortcutPlatform::Linux => {
            if parsed.ctrl {
                parts.push("Ctrl");
            }
            if parsed.alt {
                parts.push("Alt");
            }
            if parsed.shift {
                parts.push("Shift");
            }
            if parsed.cmd || parsed.meta {
                parts.push("Super");
            }
        }
    }
    parts.push(&parsed.key);
    parts.join("+")
}

/// Validates a candidate shortcut against OS reserved keys, Windows AltGr
/// conflicts, sibling in-app shortcuts, and the ScreenBot trigger shortcut.
pub fn validate_shortcut_binding(
    action: &str,
    raw_binding: &str,
    existing: &BTreeMap<String, String>,
    screenbot_shortcut: &str,
    platform: ShortcutPlatform,
) -> DesktopResult<String> {
    // Standalone Fn (🌐) is heard only by the macOS event tap and is meaningful for dictation
    // alone (Spec 012.1 requirement 5), matching the original `FN_KEY` binding.
    if raw_binding.trim().eq_ignore_ascii_case(FN_BINDING) {
        if action == "dictation" && platform == ShortcutPlatform::MacOs {
            return Ok(FN_BINDING.to_string());
        }
        return Err(DesktopError::invalid_input(
            "Fn on its own can only be bound to dictation on macOS",
        ));
    }
    let parsed = parse_shortcut(raw_binding, platform).map_err(DesktopError::invalid_input)?;
    if matches!(
        parsed.key.as_str(),
        "DOUBLE_COMMAND" | "DOUBLE_OPTION" | "DOUBLE_SHIFT" | "DOUBLE_CONTROL"
    ) {
        let label = canonical_string(&parsed, platform);
        if action == "screenbot" {
            return Ok(label);
        }
        return Err(DesktopError::invalid_input(format!(
            "{label} is reserved exclusively for ScreenBot"
        )));
    }

    // 1. OS reserved key guards
    match platform {
        ShortcutPlatform::MacOs => {
            if parsed.cmd && !parsed.ctrl && !parsed.alt {
                if !parsed.shift
                    && matches!(
                        parsed.key.as_str(),
                        "A" | "C"
                            | "V"
                            | "X"
                            | "Z"
                            | "Q"
                            | "W"
                            | "H"
                            | "M"
                            | "TAB"
                            | "Tab"
                            | "Space"
                    )
                {
                    return Err(DesktopError::invalid_input(format!(
                        "macOS system shortcut Cmd+{} cannot be overridden",
                        parsed.key
                    )));
                }
                if parsed.shift && matches!(parsed.key.as_str(), "3" | "4" | "5") {
                    return Err(DesktopError::invalid_input(format!(
                        "macOS screenshot shortcut Cmd+Shift+{} is reserved",
                        parsed.key
                    )));
                }
            }
        }
        ShortcutPlatform::Windows | ShortcutPlatform::Linux => {
            if parsed.ctrl
                && !parsed.alt
                && !parsed.shift
                && matches!(parsed.key.as_str(), "A" | "C" | "V" | "X" | "Z")
            {
                return Err(DesktopError::invalid_input(format!(
                    "System editing shortcut Ctrl+{} cannot be overridden",
                    parsed.key
                )));
            }
            if parsed.alt && !parsed.ctrl && matches!(parsed.key.as_str(), "F4" | "Tab" | "TAB") {
                return Err(DesktopError::invalid_input(format!(
                    "System window shortcut Alt+{} is reserved",
                    parsed.key
                )));
            }
            if parsed.meta {
                return Err(DesktopError::invalid_input(
                    "OS Super/Win modifier combinations are reserved by the desktop environment",
                ));
            }
            // Windows AltGr conflict: Ctrl+Alt(+Shift)+<printable> collides with international layouts
            if platform == ShortcutPlatform::Windows
                && parsed.ctrl
                && parsed.alt
                && parsed.key.len() == 1
            {
                return Err(DesktopError::invalid_input(
                    "Ctrl+Alt+<key> conflicts with Windows AltGr international input",
                ));
            }
        }
    }

    let normalized = canonical_string(&parsed, platform);

    // 2. Conflict against ScreenBot shortcut (skipped when editing screenbot itself)
    if action != "screenbot" {
        if let Ok(sb) = parse_shortcut(screenbot_shortcut, platform) {
            if canonical_string(&sb, platform).eq_ignore_ascii_case(&normalized) {
                return Err(DesktopError::new(
                    "SHORTCUT_CONFLICT",
                    format!("Shortcut {normalized} conflicts with ScreenBot trigger"),
                ));
            }
        }
    }

    // 3. Conflict against other in-app actions
    for (other_action, other_raw) in existing {
        if other_action == action {
            continue;
        }
        if let Ok(other_parsed) = parse_shortcut(other_raw, platform) {
            if canonical_string(&other_parsed, platform).eq_ignore_ascii_case(&normalized) {
                return Err(DesktopError::new(
                    "SHORTCUT_CONFLICT",
                    format!("Shortcut {normalized} is already assigned to '{other_action}'"),
                ));
            }
        }
    }

    Ok(normalized)
}

pub struct ShortcutsStore {
    path: PathBuf,
    platform: ShortcutPlatform,
    inner: Mutex<(PersistedShortcuts, bool)>,
}

impl ShortcutsStore {
    pub fn load_or_default(path: PathBuf, platform: ShortcutPlatform) -> Self {
        let data = read_shortcuts_from_disk(&path).unwrap_or_default();
        Self {
            path,
            platform,
            inner: Mutex::new((data, false)),
        }
    }

    pub fn from_app(app: &AppHandle) -> Self {
        let base_dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        Self::load_or_default(
            base_dir.join("keyboard-shortcuts.json"),
            ShortcutPlatform::current(),
        )
    }

    pub fn get(&self) -> KeyboardShortcutsView {
        let guard = self.inner.lock();
        match guard {
            Ok(g) => KeyboardShortcutsView {
                bindings: g.0.bindings.clone(),
                screenbot_shortcut: g.0.screenbot_shortcut.clone(),
                recording: g.1,
            },
            Err(_) => KeyboardShortcutsView {
                bindings: default_bindings(),
                screenbot_shortcut: default_screenbot_shortcut(),
                recording: false,
            },
        }
    }

    /// Whether dictation is bound to the standalone Fn key (and no shortcut is being recorded).
    pub fn dictation_uses_fn(&self) -> bool {
        self.inner.lock().is_ok_and(|g| {
            !g.1 && g
                .0
                .bindings
                .get("dictation")
                .is_some_and(|b| b == FN_BINDING)
        })
    }

    pub fn set_recording(&self, recording: bool) -> KeyboardShortcutsView {
        if let Ok(mut g) = self.inner.lock() {
            g.1 = recording;
            return KeyboardShortcutsView {
                bindings: g.0.bindings.clone(),
                screenbot_shortcut: g.0.screenbot_shortcut.clone(),
                recording: g.1,
            };
        }
        self.get()
    }

    pub fn set_binding(
        &self,
        action: &str,
        binding: Option<String>,
    ) -> DesktopResult<KeyboardShortcutsView> {
        if !KNOWN_ACTIONS.contains(&action) {
            return Err(DesktopError::invalid_input(format!(
                "Unknown shortcut action '{action}'"
            )));
        }

        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::storage("Shortcuts mutex poisoned"))?;

        match binding {
            Some(raw) if !raw.trim().is_empty() => {
                let normalized = validate_shortcut_binding(
                    action,
                    &raw,
                    &guard.0.bindings,
                    &guard.0.screenbot_shortcut,
                    self.platform,
                )?;
                if action == "screenbot" {
                    guard.0.screenbot_shortcut = normalized;
                } else {
                    guard.0.bindings.insert(action.to_string(), normalized);
                }
            }
            _ => {
                if action == "screenbot" {
                    guard.0.screenbot_shortcut = default_screenbot_shortcut();
                } else {
                    guard.0.bindings.remove(action);
                }
            }
        }

        write_shortcuts_atomic(&self.path, &guard.0)?;
        Ok(KeyboardShortcutsView {
            bindings: guard.0.bindings.clone(),
            screenbot_shortcut: guard.0.screenbot_shortcut.clone(),
            recording: guard.1,
        })
    }
}

fn read_shortcuts_from_disk(path: &Path) -> Option<PersistedShortcuts> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_shortcuts_atomic(path: &Path, data: &PersistedShortcuts) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DesktopError::storage(format!("Failed to create shortcuts dir: {e}")))?;
    }
    let tmp = path.with_extension("json.next");
    let json = serde_json::to_vec_pretty(data)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize shortcuts: {e}")))?;
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp)
            .map_err(|e| DesktopError::storage(format!("Failed to create temp shortcuts: {e}")))?;
        file.write_all(&json)
            .map_err(|e| DesktopError::storage(format!("Failed to write temp shortcuts: {e}")))?;
        file.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync temp shortcuts: {e}")))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }

    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit shortcuts: {e}")))?;
    Ok(())
}

#[tauri::command]
pub fn shortcuts_get(
    window: WebviewWindow,
    store: State<'_, ShortcutsStore>,
) -> DesktopResult<KeyboardShortcutsView> {
    ensure_main_window(&window, "shortcuts_get")?;
    Ok(store.get())
}

#[tauri::command]
pub fn shortcuts_set(
    window: WebviewWindow,
    store: State<'_, ShortcutsStore>,
    action: String,
    binding: Option<String>,
) -> DesktopResult<KeyboardShortcutsView> {
    ensure_main_window(&window, "shortcuts_set")?;
    store.set_binding(&action, binding)
}

#[tauri::command]
pub fn shortcuts_set_recording(
    window: WebviewWindow,
    store: State<'_, ShortcutsStore>,
    recording: bool,
) -> DesktopResult<KeyboardShortcutsView> {
    ensure_main_window(&window, "shortcuts_set_recording")?;
    Ok(store.set_recording(recording))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn standalone_fn_is_dictation_only_on_macos() {
        let existing = default_bindings();
        let sb = default_screenbot_shortcut();
        assert_eq!(
            validate_shortcut_binding("dictation", "fn", &existing, &sb, ShortcutPlatform::MacOs)
                .unwrap(),
            "Fn"
        );
        assert!(
            validate_shortcut_binding("newChat", "Fn", &existing, &sb, ShortcutPlatform::MacOs)
                .is_err()
        );
        assert!(
            validate_shortcut_binding("dictation", "Fn", &existing, &sb, ShortcutPlatform::Windows)
                .is_err()
        );
    }

    #[test]
    fn store_reports_fn_dictation_binding() {
        let dir = tempdir().unwrap();
        let store =
            ShortcutsStore::load_or_default(dir.path().join("s.json"), ShortcutPlatform::MacOs);
        assert!(!store.dictation_uses_fn());
        store
            .set_binding("dictation", Some("Fn".to_string()))
            .unwrap();
        assert!(store.dictation_uses_fn());
        store.set_recording(true);
        assert!(
            !store.dictation_uses_fn(),
            "recording suspends the Fn action"
        );
        store.set_recording(false);
        store.set_binding("dictation", None).unwrap();
        assert!(!store.dictation_uses_fn());
    }

    #[test]
    fn blocks_macos_reserved_shortcuts() {
        let existing = default_bindings();
        let err = validate_shortcut_binding(
            "newChat",
            "Cmd+Q",
            &existing,
            "DoubleCommand",
            ShortcutPlatform::MacOs,
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_INPUT");

        let shot_err = validate_shortcut_binding(
            "newChat",
            "Cmd+Shift+4",
            &existing,
            "DoubleCommand",
            ShortcutPlatform::MacOs,
        )
        .unwrap_err();
        assert_eq!(shot_err.code, "INVALID_INPUT");
    }

    #[test]
    fn blocks_windows_altgr_and_system_reserved_keys() {
        let existing = default_bindings();
        let altgr_err = validate_shortcut_binding(
            "newChat",
            "Ctrl+Alt+E",
            &existing,
            "Ctrl+Shift+2",
            ShortcutPlatform::Windows,
        )
        .unwrap_err();
        assert_eq!(altgr_err.code, "INVALID_INPUT");
        assert!(altgr_err.message.contains("AltGr"));

        let f4_err = validate_shortcut_binding(
            "newChat",
            "Alt+F4",
            &existing,
            "Ctrl+Shift+2",
            ShortcutPlatform::Windows,
        )
        .unwrap_err();
        assert_eq!(f4_err.code, "INVALID_INPUT");
    }

    #[test]
    fn blocks_duplicate_and_screenbot_conflicts() {
        let existing = default_bindings();
        let dup = validate_shortcut_binding(
            "newChat",
            "CmdOrCtrl+K",
            &existing,
            "DoubleCommand",
            ShortcutPlatform::MacOs,
        )
        .unwrap_err();
        assert_eq!(dup.code, "SHORTCUT_CONFLICT");

        let sb = validate_shortcut_binding(
            "newChat",
            "Ctrl+Shift+2",
            &existing,
            "Ctrl+Shift+2",
            ShortcutPlatform::Windows,
        )
        .unwrap_err();
        assert_eq!(sb.code, "SHORTCUT_CONFLICT");
    }

    #[test]
    fn persists_valid_shortcut_and_recording_state() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("keyboard-shortcuts.json");
        let store = ShortcutsStore::load_or_default(path.clone(), ShortcutPlatform::MacOs);

        let rec = store.set_recording(true);
        assert!(rec.recording);

        let updated = store
            .set_binding("newChat", Some("Cmd+Shift+N".to_string()))
            .unwrap();
        assert_eq!(
            updated.bindings.get("newChat").map(String::as_str),
            Some("Cmd+Shift+N")
        );

        let reloaded = ShortcutsStore::load_or_default(path, ShortcutPlatform::MacOs);
        assert_eq!(
            reloaded.get().bindings.get("newChat").map(String::as_str),
            Some("Cmd+Shift+N")
        );
    }
}
