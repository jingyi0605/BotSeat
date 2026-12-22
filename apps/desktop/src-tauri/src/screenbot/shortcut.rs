use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{DesktopError, DesktopResult};
use crate::shortcuts::{ShortcutPlatform, validate_shortcut_binding};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChordModifier {
    Command,
    Option,
    Shift,
    Control,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScreenBotShortcut {
    Chord { modifier: ChordModifier },
    Accelerator { accelerator: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListenerMode {
    Tap,
    Poll,
    Shortcut,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotShortcutConfig {
    pub shortcut: ScreenBotShortcut,
    pub watch_fn: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotShortcutStatus {
    pub shortcut: ScreenBotShortcut,
    pub watch_fn: bool,
    pub mode: Option<ListenerMode>,
    pub fn_watching: bool,
    pub input_monitoring_granted: bool,
    pub screen_recording_granted: bool,
    pub display_label: String,
}

impl ScreenBotShortcut {
    pub fn default_for_platform(platform: ShortcutPlatform) -> Self {
        match platform {
            ShortcutPlatform::MacOs => Self::Chord {
                modifier: ChordModifier::Command,
            },
            ShortcutPlatform::Windows | ShortcutPlatform::Linux => Self::Accelerator {
                accelerator: "Ctrl+Shift+2".to_string(),
            },
        }
    }

    pub fn canonical_label(&self) -> String {
        match self {
            Self::Chord { modifier } => match modifier {
                ChordModifier::Command => "DoubleCommand".to_string(),
                ChordModifier::Option => "DoubleOption".to_string(),
                ChordModifier::Shift => "DoubleShift".to_string(),
                ChordModifier::Control => "DoubleControl".to_string(),
            },
            Self::Accelerator { accelerator } => accelerator.clone(),
        }
    }
}

impl Default for ScreenBotShortcutConfig {
    fn default() -> Self {
        let platform = ShortcutPlatform::current();
        Self {
            shortcut: ScreenBotShortcut::default_for_platform(platform),
            watch_fn: matches!(platform, ShortcutPlatform::MacOs),
        }
    }
}

pub fn validate_screenbot_shortcut(
    shortcut: &ScreenBotShortcut,
    in_app_bindings: &BTreeMap<String, String>,
    platform: ShortcutPlatform,
) -> DesktopResult<ScreenBotShortcut> {
    match shortcut {
        ScreenBotShortcut::Chord { modifier } => {
            if !matches!(platform, ShortcutPlatform::MacOs) {
                return Err(DesktopError::invalid_input(
                    "Double-modifier chords are supported only on macOS; use a standard accelerator on Windows/Linux",
                ));
            }
            Ok(ScreenBotShortcut::Chord {
                modifier: *modifier,
            })
        }
        ScreenBotShortcut::Accelerator { accelerator } => {
            let normalized =
                validate_shortcut_binding("screenbot", accelerator, in_app_bindings, "", platform)?;
            Ok(ScreenBotShortcut::Accelerator {
                accelerator: normalized,
            })
        }
    }
}

pub fn load_shortcut_config(path: &PathBuf) -> ScreenBotShortcutConfig {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<ScreenBotShortcutConfig>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_shortcut_config(path: &PathBuf, cfg: &ScreenBotShortcutConfig) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            DesktopError::storage(format!("Failed to create ScreenBot config dir: {e}"))
        })?;
    }
    let tmp = path.with_extension("json.next");
    let data = serde_json::to_vec_pretty(cfg)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize ScreenBot config: {e}")))?;
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| DesktopError::storage(format!("Failed to open ScreenBot tmp: {e}")))?;
        f.write_all(&data)
            .map_err(|e| DesktopError::storage(format!("Failed to write ScreenBot tmp: {e}")))?;
        f.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync ScreenBot tmp: {e}")))?;
    }
    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit ScreenBot config: {e}")))?;
    Ok(())
}
