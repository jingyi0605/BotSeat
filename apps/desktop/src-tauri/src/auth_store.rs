use keyring::Entry;
use tauri::WebviewWindow;

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

const KEYRING_SERVICE: &str = "dev.botseat.desktop";
const MAX_SCOPE_LEN: usize = 256;
const MAX_TOKEN_LEN: usize = 16_384;

fn validate_scope(scope: &str) -> DesktopResult<&str> {
    let trimmed = scope.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SCOPE_LEN {
        return Err(DesktopError::invalid_input(
            "Auth store scope must be 1..=256 characters",
        ));
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(DesktopError::invalid_input(
            "Auth store scope contains invalid control characters",
        ));
    }
    Ok(trimmed)
}

fn keyring_entry(scope: &str) -> DesktopResult<Entry> {
    let valid_scope = validate_scope(scope)?;
    Entry::new(KEYRING_SERVICE, valid_scope)
        .map_err(|e| DesktopError::keyring(format!("Failed to initialize OS keyring entry: {e}")))
}

#[tauri::command]
pub fn auth_store_read(window: WebviewWindow, scope: String) -> DesktopResult<Option<String>> {
    ensure_main_window(&window, "auth_store_read")?;
    let entry = keyring_entry(&scope)?;
    match entry.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(DesktopError::keyring(format!(
            "Failed to read credential from OS keyring: {err}"
        ))),
    }
}

#[tauri::command]
pub fn auth_store_write(window: WebviewWindow, scope: String, token: String) -> DesktopResult<()> {
    ensure_main_window(&window, "auth_store_write")?;
    if token.is_empty() || token.len() > MAX_TOKEN_LEN {
        return Err(DesktopError::invalid_input(
            "Auth token must be 1..=16384 bytes",
        ));
    }
    let entry = keyring_entry(&scope)?;
    entry
        .set_password(&token)
        .map_err(|e| DesktopError::keyring(format!("Failed to store credential: {e}")))
}

#[tauri::command]
pub fn auth_store_clear(window: WebviewWindow, scope: String) -> DesktopResult<()> {
    ensure_main_window(&window, "auth_store_clear")?;
    let entry = keyring_entry(&scope)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(DesktopError::keyring(format!(
            "Failed to clear credential from OS keyring: {err}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_overlong_and_control_char_scopes() {
        assert!(validate_scope("").is_err());
        assert!(validate_scope("   ").is_err());
        assert!(validate_scope("bad\nscope").is_err());
        assert!(validate_scope(&"a".repeat(MAX_SCOPE_LEN + 1)).is_err());
        assert_eq!(
            validate_scope("personal|http://127.0.0.1:8787|u1").unwrap(),
            "personal|http://127.0.0.1:8787|u1"
        );
    }
}
