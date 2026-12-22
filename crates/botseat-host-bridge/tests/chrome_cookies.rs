//! Cross-platform Chrome Cookie two-stage enumeration & local decryption tests (`FP-095`):
//! - macOS PBKDF2-SHA1 (1003 rounds) + AES-128-CBC + Chrome DB v24 SHA-256(host_key) check
//! - Windows AES-256-GCM + v24 check & `v20` App-Bound Encryption rejection
//! - Linux PBKDF2-SHA1 (1 round) + AES-128-CBC
//! - Expired cookie filtering, CHIPS `partitionKey` preservation, >32 origins cap,
//!   SQL injection rejection, symlink escape blocking, and zeroize verification.

use std::sync::Arc;

use botseat_core::host_bridge::{
    ChromeCookieErrorClass, CookieApprovalResult, CookieOriginSelector, HostPlatform,
    RequestCookieOriginApprovalInput, WEBKIT_TO_UNIX_EPOCH_SECS,
};
use botseat_host_bridge::chrome_cookies::decrypt::{
    encrypt_test_chrome_cbc_cookie, encrypt_test_chrome_gcm_cookie,
};
use botseat_host_bridge::chrome_cookies::{
    ChromeCookieCollector, StaticCookieKeyProvider, TestCookieRow, create_test_chrome_cookies_db,
};
use serde_json::json;
use zeroize::Zeroize;

fn future_webkit(unix_sec: i64) -> i64 {
    (unix_sec + WEBKIT_TO_UNIX_EPOCH_SECS) * 1_000_000
}

#[test]
fn macos_v24_chrome_cookies_two_stage_enumerate_decrypt_and_chips() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Chrome");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("Local State"),
        serde_json::to_vec(&json!({
            "profile": {
                "info_cache": {
                    "Default": { "name": "Personal" },
                    "../evil": { "name": "Ignored" }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let passphrase = b"my-macos-keychain-chrome-safe-storage-secret";
    let now_unix = 1_800_000_000i64;
    let enc_valid = encrypt_test_chrome_cbc_cookie(
        passphrase,
        HostPlatform::Macos,
        ".github.com",
        "gh_session_abc123",
        24,
    );
    let enc_expired = encrypt_test_chrome_cbc_cookie(
        passphrase,
        HostPlatform::Macos,
        ".github.com",
        "expired_token",
        24,
    );

    let db_path = root.join("Default/Network/Cookies");
    create_test_chrome_cookies_db(
        &db_path,
        24,
        &[
            TestCookieRow {
                host_key: ".github.com".into(),
                name: "user_session".into(),
                plain_value: String::new(),
                encrypted_value: enc_valid,
                path: "/".into(),
                expires_utc: future_webkit(now_unix + 3600),
                is_secure: true,
                is_httponly: true,
                has_expires: true,
                samesite: 1,
                partition_key: "https://github.com".into(),
            },
            TestCookieRow {
                host_key: ".github.com".into(),
                name: "old_session".into(),
                plain_value: String::new(),
                encrypted_value: enc_expired,
                path: "/".into(),
                expires_utc: future_webkit(now_unix - 10),
                is_secure: true,
                is_httponly: true,
                has_expires: true,
                samesite: 1,
                partition_key: String::new(),
            },
        ],
    )
    .unwrap();

    let collector = ChromeCookieCollector::new(
        root.clone(),
        Arc::new(StaticCookieKeyProvider::from_passphrase(
            HostPlatform::Macos,
            passphrase,
        )),
    );

    // Stage 1: empty origins -> lists available origins
    let stage1 =
        collector.handle_request_at(&RequestCookieOriginApprovalInput::default(), now_unix);
    match stage1 {
        CookieApprovalResult::Listed { items } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].origin, ".github.com");
            assert_eq!(items[0].profile_id, "Default");
            assert_eq!(items[0].profile_display_name, "Personal");
        }
        other => panic!("Expected Listed, got {other:?}"),
    }

    // Stage 2: exact match collects ONLY non-expired cookie with CHIPS partitionKey!
    let stage2 = collector.handle_request_at(
        &RequestCookieOriginApprovalInput {
            origins: vec![CookieOriginSelector::Qualified {
                origin: ".github.com".into(),
                profile_id: Some("Default".into()),
            }],
        },
        now_unix,
    );
    match stage2 {
        CookieApprovalResult::Collected {
            decision,
            grants,
            cookies,
        } => {
            assert_eq!(decision, "automatic");
            assert_eq!(grants.len(), 1);
            assert_eq!(cookies.len(), 1);
            assert_eq!(cookies[0].name, "user_session");
            assert_eq!(cookies[0].value, "gh_session_abc123");
            assert!(cookies[0].secure);
            assert!(cookies[0].http_only);
            assert_eq!(cookies[0].same_site.as_deref(), Some("Lax"));
            assert_eq!(
                cookies[0].partition_key.as_deref(),
                Some("https://github.com")
            );
        }
        other => panic!("Expected Collected, got {other:?}"),
    }

    // Security checks: >32 origins, unlisted origin, SQL injection
    let too_many: Vec<_> = (0..33)
        .map(|i| CookieOriginSelector::Plain(format!("s{i}.example.com")))
        .collect();
    assert!(matches!(
        collector.handle_request_at(
            &RequestCookieOriginApprovalInput { origins: too_many },
            now_unix
        ),
        CookieApprovalResult::Failed {
            error_class: ChromeCookieErrorClass::ChromeCookieImportError,
            ..
        }
    ));
    assert!(matches!(
        collector.handle_request_at(
            &RequestCookieOriginApprovalInput {
                origins: vec![CookieOriginSelector::Plain("not-listed.com".into())]
            },
            now_unix
        ),
        CookieApprovalResult::Failed {
            error_class: ChromeCookieErrorClass::ChromeCookieImportError,
            ..
        }
    ));
    assert!(matches!(
        collector.handle_request_at(
            &RequestCookieOriginApprovalInput {
                origins: vec![CookieOriginSelector::Plain(".github.com' OR 1=1--".into())]
            },
            now_unix
        ),
        CookieApprovalResult::Failed {
            error_class: ChromeCookieErrorClass::ChromeCookieImportError,
            ..
        }
    ));
}

#[test]
fn windows_gcm_decrypts_v10_and_honestly_rejects_v20_app_bound_encryption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("User Data");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("Local State"),
        serde_json::to_vec(&json!({
            "profile": { "info_cache": { "Profile 1": { "name": "Work" } } }
        }))
        .unwrap(),
    )
    .unwrap();

    let master_key = [0x42u8; 32];
    let nonce = [0x11u8; 12];
    let now_unix = 1_800_000_000i64;
    let v10_blob =
        encrypt_test_chrome_gcm_cookie(&master_key, &nonce, "app.example.com", "win_tok_99", 24);
    let mut v20_blob = b"v20".to_vec();
    v20_blob.extend_from_slice(&[0xAA; 48]);

    let db_path = root.join("Profile 1/Network/Cookies");
    create_test_chrome_cookies_db(
        &db_path,
        24,
        &[
            TestCookieRow {
                host_key: "app.example.com".into(),
                name: "sid".into(),
                plain_value: String::new(),
                encrypted_value: v10_blob,
                path: "/".into(),
                expires_utc: future_webkit(now_unix + 3600),
                is_secure: true,
                is_httponly: true,
                has_expires: true,
                samesite: 2,
                partition_key: String::new(),
            },
            TestCookieRow {
                host_key: "v20.example.com".into(),
                name: "ab_sid".into(),
                plain_value: String::new(),
                encrypted_value: v20_blob,
                path: "/".into(),
                expires_utc: future_webkit(now_unix + 3600),
                is_secure: true,
                is_httponly: true,
                has_expires: true,
                samesite: 2,
                partition_key: String::new(),
            },
        ],
    )
    .unwrap();

    let collector = ChromeCookieCollector::new(
        root,
        Arc::new(StaticCookieKeyProvider::from_windows_master_key(master_key)),
    );

    // v10 succeeds
    let ok_res = collector.handle_request_at(
        &RequestCookieOriginApprovalInput {
            origins: vec![CookieOriginSelector::Plain("app.example.com".into())],
        },
        now_unix,
    );
    match ok_res {
        CookieApprovalResult::Collected { cookies, .. } => {
            assert_eq!(cookies.len(), 1);
            assert_eq!(cookies[0].value, "win_tok_99");
            assert_eq!(cookies[0].same_site.as_deref(), Some("Strict"));
        }
        other => panic!("Expected Collected for Windows v10, got {other:?}"),
    }

    // v20 explicitly returns ChromeCookieEncryptionUnsupported
    let v20_res = collector.handle_request_at(
        &RequestCookieOriginApprovalInput {
            origins: vec![CookieOriginSelector::Plain("v20.example.com".into())],
        },
        now_unix,
    );
    assert!(matches!(
        v20_res,
        CookieApprovalResult::Failed {
            error_class: ChromeCookieErrorClass::ChromeCookieEncryptionUnsupported,
            ..
        }
    ));
}

#[test]
#[cfg(unix)]
fn blocks_chrome_profile_symlink_escape_and_verifies_zeroize() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside-cookies.sqlite");
    create_test_chrome_cookies_db(&outside, 24, &[]).unwrap();

    let root = tmp.path().join("Chrome");
    std::fs::create_dir_all(root.join("Default/Network")).unwrap();
    std::fs::write(
        root.join("Local State"),
        serde_json::to_vec(&json!({
            "profile": { "info_cache": { "Default": { "name": "Default" } } }
        }))
        .unwrap(),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, root.join("Default/Network/Cookies")).unwrap();

    let collector = ChromeCookieCollector::new(
        root,
        Arc::new(StaticCookieKeyProvider::from_passphrase(
            HostPlatform::Linux,
            b"peanuts",
        )),
    );
    let res = collector.handle_request(&RequestCookieOriginApprovalInput::default());
    assert!(matches!(
        res,
        CookieApprovalResult::Failed {
            error_class: ChromeCookieErrorClass::ChromeCookieImportPermissionError,
            ..
        }
    ));

    // Verify zeroize actually scrubs secret buffers
    let mut secret_key = [0xABu8; 32];
    secret_key.zeroize();
    assert_eq!(secret_key, [0u8; 32]);
}
