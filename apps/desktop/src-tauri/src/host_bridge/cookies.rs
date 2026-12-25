//! Desktop OS Chrome cookie key provider (`FP-095`):
//! - macOS / Linux: delegates to `botseat_host_bridge::chrome_cookies::SystemCookieKeyProvider`
//! - Windows: decrypts Chrome `Local State` `os_crypt.encrypted_key` via native Win32 DPAPI
//!   (`CryptUnprotectData`), copying the 32-byte AES-256-GCM key into `Zeroizing<[u8; 32]>`.

use std::path::Path;

use botseat_host_bridge::chrome_cookies::CookieKeyProvider;
#[cfg(not(target_os = "windows"))]
use botseat_host_bridge::chrome_cookies::SystemCookieKeyProvider;
use botseat_host_bridge::chrome_cookies::decrypt::{ChromeDecryptionKey, CookieDecryptError};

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

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use base64::Engine as _;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    #[test]
    fn windows_dpapi_roundtrip_and_optional_real_chrome_local_state() {
        let secret = [0x5Au8; 32];
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: secret.len() as u32,
            pbData: secret.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        // Prefer user-scoped DPAPI; under non-interactive OpenSSH public-key (S4U) logon Windows
        // returns NTE_BAD_KEY_STATE / SEC_E_DELEGATION_REQUIRED (0x80090345) for user DPAPI, so
        // fall back to CRYPTPROTECT_LOCAL_MACHINE to still exercise real Win32 CryptUnprotectData.
        let user_res = unsafe {
            CryptProtectData(
                &mut in_blob,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        let dpapi_scope = if user_res.is_ok() {
            "current_user"
        } else {
            unsafe {
                CryptProtectData(
                    &mut in_blob,
                    None,
                    None,
                    None,
                    None,
                    CRYPTPROTECT_UI_FORBIDDEN | CRYPTPROTECT_LOCAL_MACHINE,
                    &mut out_blob,
                )
                .expect("CryptProtectData (LOCAL_MACHINE fallback) should succeed on Windows");
            }
            "local_machine_s4u_fallback"
        };
        let mut payload = b"DPAPI".to_vec();
        unsafe {
            payload.extend_from_slice(std::slice::from_raw_parts(
                out_blob.pbData,
                out_blob.cbData as usize,
            ));
            let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&payload);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Local State"),
            serde_json::json!({ "os_crypt": { "encrypted_key": b64 } }).to_string(),
        )
        .unwrap();

        let key = DesktopCookieKeyProvider
            .resolve_key(dir.path())
            .expect("DesktopCookieKeyProvider must decrypt DPAPI key");
        match key {
            ChromeDecryptionKey::Aes256Gcm(recovered) => {
                assert_eq!(recovered.as_slice(), &secret);
                eprintln!(
                    "[Windows-live] DPAPI CryptProtectData -> CryptUnprotectData 32-byte roundtrip PASS (scope={dpapi_scope})"
                );
            }
            other => panic!(
                "Expected Aes256Gcm key, got {:?}",
                std::mem::discriminant(&other)
            ),
        }

        // Also check real Chrome Local State on this Windows host if installed (never print key bytes!)
        if let Some(real_root) =
            botseat_host_bridge::chrome_cookies::ChromeCookieCollector::default_chrome_root()
            && real_root.join("Local State").is_file()
        {
            match DesktopCookieKeyProvider.resolve_key(&real_root) {
                Ok(ChromeDecryptionKey::Aes256Gcm(_)) => {
                    eprintln!(
                        "[Windows-live] Real Chrome Local State DPAPI decrypt PASS (32-byte key verified, redacted)"
                    );
                }
                Ok(_) => panic!("Unexpected non-AES-256-GCM key on Windows"),
                Err(e) => {
                    eprintln!(
                        "[Windows-live] Real Chrome Local State DPAPI check (expected class {:?}): {}",
                        e.class, e.message
                    );
                }
            }
            let collector = botseat_host_bridge::chrome_cookies::ChromeCookieCollector::new(
                real_root,
                std::sync::Arc::new(DesktopCookieKeyProvider),
            );
            let res = collector.handle_request(
                &botseat_core::host_bridge::RequestCookieOriginApprovalInput { origins: vec![] },
            );
            match res {
                botseat_core::host_bridge::CookieApprovalResult::Listed { items } => {
                    eprintln!(
                        "[Windows-live] Real ChromeCookieCollector enumerate PASS (origin_count={})",
                        items.len()
                    );
                }
                other => {
                    eprintln!(
                        "[Windows-live] Real ChromeCookieCollector enumerate returned variant: {:?}",
                        std::mem::discriminant(&other)
                    );
                }
            }
        }
    }
}
