use serde::Serialize;

/// Structured IPC error returned by all Tauri desktop host commands.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct DesktopError {
    pub code: &'static str,
    pub message: String,
}

impl DesktopError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self {
            code: "INVALID_INPUT",
            message: message.into(),
        }
    }

    pub fn forbidden_window(window_label: &str, command: &str) -> Self {
        Self {
            code: "FORBIDDEN_WINDOW",
            message: format!(
                "Window '{window_label}' is not permitted to invoke privileged command '{command}'"
            ),
        }
    }

    pub fn keyring(message: impl Into<String>) -> Self {
        Self {
            code: "KEYRING_ERROR",
            message: message.into(),
        }
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self {
            code: "STORAGE_ERROR",
            message: message.into(),
        }
    }

    pub fn glass(message: impl Into<String>) -> Self {
        Self {
            code: "GLASS_ERROR",
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "INTERNAL_ERROR",
            message: message.into(),
        }
    }
}

pub type DesktopResult<T> = Result<T, DesktopError>;
