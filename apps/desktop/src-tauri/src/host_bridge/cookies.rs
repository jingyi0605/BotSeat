//! Desktop OS Chrome cookie key provider (`FP-095`):
//! - macOS / Linux: delegates to `botseat_host_bridge::chrome_cookies::SystemCookieKeyProvider`
//! - Windows: decrypts Chrome `Local State` `os_crypt.encrypted_key` via native Win32 DPAPI
//!   (`CryptUnprotectData`), copying the 32-byte AES-256-GCM key into `Zeroizing<[u8; 32]>`.

use std::path::Path;

use botseat_host_bridge::chrome_cookies::decrypt::{ChromeDecryptionKey, CookieDecryptError};
use botseat_host_bridge::chrome_cookies::{CookieKeyProvider, SystemCookieKeyProvider};

#[derive(Debug, Default, Clone, Copy)]
pub struct DesktopCookieKeyProvider;

impl CookieKeyProvider for DesktopCookieKeyProvider {
    fn resolve_key(&self, chrome_root: &Path) -> Result<ChromeDecryptionKey, CookieDecryptError> {
        #[cfg(not(target_os = "windows"))]
        {
            SystemCookieKeyProvider.resolve_key(chrome_root)
        }

        #[cfg(target_os = "windows")]
        {
            resolve_windows_dpapi_key(chrome_root)
        }
    }
}

#[cfg(target_os = "windows")]
fn resolve_windows_dpapi_key(
    chrome_root: &Path,
) -> Result<ChromeDecryptionKey, CookieDecryptError> {
    use base64::Engine as _;
    use botseat_core::host_bridge::ChromeCookieErrorClass;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    use zeroize::Zeroizing;

    let local_state_path = chrome_root.join("Local State");
    let raw = std::fs::read_to_string(&local_state_path).map_err(|e| CookieDecryptError {
        class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
        message: format!("Failed to read Chrome Local State: {e}"),
    })?;
    let json: serde_json::Value = serde_json::from_str(&raw).map_err(|e| CookieDecryptError {
        class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
        message: format!("Failed to parse Chrome Local State: {e}"),
    })?;
    let enc_b64 = json["os_crypt"]["encrypted_key"]
        .as_str()
        .ok_or_else(|| CookieDecryptError {
            class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
            message: "Chrome Local State missing os_crypt.encrypted_key".to_owned(),
        })?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(enc_b64.trim())
        .map_err(|e| CookieDecryptError {
            class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
            message: format!("Invalid base64 in Chrome encrypted_key: {e}"),
        })?;
    let dpapi_blob = decoded
        .strip_prefix(b"DPAPI")
        .ok_or_else(|| CookieDecryptError {
            class: ChromeCookieErrorClass::ChromeCookieEncryptionUnsupported,
            message: "Chrome encrypted_key does not use DPAPI prefix".to_owned(),
        })?;

    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: dpapi_blob.len() as u32,
        pbData: dpapi_blob.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    let ok = unsafe {
        CryptUnprotectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok.is_err() || out_blob.pbData.is_null() {
        return Err(CookieDecryptError {
            class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
            message: "Windows DPAPI CryptUnprotectData failed for Chrome key".to_owned(),
        });
    }

    let key_res = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let res = if slice.len() == 32 {
            let mut key = Zeroizing::new([0u8; 32]);
            key.copy_from_slice(slice);
            Ok(ChromeDecryptionKey::Aes256Gcm(key))
        } else {
            Err(CookieDecryptError {
                class: ChromeCookieErrorClass::ChromeCookieEncryptionUnsupported,
                message: format!(
                    "Unexpected decrypted Chrome master key length: {}",
                    slice.len()
                ),
            })
        };
        // Zero raw Win32 buffer before freeing
        std::ptr::write_bytes(out_blob.pbData, 0, out_blob.cbData as usize);
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
        res
    };
    key_res
}
