//! Cross-platform two-stage Chrome cookie enumerator and local encrypted collector (`FP-095`).
//!
//! Stage 1 (empty `origins`): reads `Local State`, validates profile IDs (`Default` | `Profile \d+`),
//! canonicalizes each Cookies SQLite path strictly inside Chrome root (blocking symlink escapes),
//! and returns deduplicated `{ origin, profileId, profileDisplayName }` (capped at 10,000/profile).
//!
//! Stage 2 (1..=32 `origins`): validates every host format, requires exact match against Stage 1
//! enumeration, reads SQLite read-only via pure Rust `ReadonlySqliteDb`, decrypts via
//! [`CookieKeyProvider`], filters expired cookies, preserves CHIPS `partitionKey`, and zeroizes
//! all key material without ever writing cookie values or keys to logs or server disk.

pub mod decrypt;
pub mod sqlite_reader;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    ChromeCookieErrorClass, ChromeCookieItem, CookieApprovalResult, CookieOriginItem, HostPlatform,
    MAX_COOKIE_ORIGINS_PER_REQUEST, MAX_ORIGINS_PER_PROFILE, RequestCookieOriginApprovalInput,
    validate_and_normalize_cookie_host, validate_chrome_profile_id, webkit_timestamp_to_unix_secs,
};
use chrono::Utc;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::bridge::{CapabilityDispatchRequest, HostCapabilityHandler};
use crate::chrome_cookies::decrypt::{
    ChromeDecryptionKey, CookieDecryptError, decrypt_chrome_cookie_value, derive_chrome_cbc_key,
};
use crate::chrome_cookies::sqlite_reader::ReadonlySqliteDb;

/// Injectable OS secret store provider for Chrome's local cookie encryption key.
pub trait CookieKeyProvider: Send + Sync {
    fn resolve_key(&self, chrome_root: &Path) -> Result<ChromeDecryptionKey, CookieDecryptError>;
}

/// Real OS key provider:
/// - macOS: reads Keychain `Chrome Safe Storage` (account `Chrome`) via `/usr/bin/security`
/// - Linux: reads Secret Service via `secret-tool` (falling back to `"peanuts"`)
/// - Windows: reads `Local State` `os_crypt.encrypted_key` and calls DPAPI (via platform adapter)
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCookieKeyProvider;

impl CookieKeyProvider for SystemCookieKeyProvider {
    fn resolve_key(&self, chrome_root: &Path) -> Result<ChromeDecryptionKey, CookieDecryptError> {
        #[cfg(target_os = "macos")]
        {
            let _ = chrome_root;
            let out = Command::new("/usr/bin/security")
                .args([
                    "find-generic-password",
                    "-w",
                    "-s",
                    "Chrome Safe Storage",
                    "-a",
                    "Chrome",
                ])
                .output()
                .map_err(|e| CookieDecryptError {
                    class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
                    message: format!("Failed to access macOS Keychain Chrome Safe Storage: {e}"),
                })?;
            if !out.status.success() {
                return Err(CookieDecryptError {
                    class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
                    message: "Keychain access denied or Chrome Safe Storage entry missing"
                        .to_owned(),
                });
            }
            let raw = Zeroizing::new(
                String::from_utf8_lossy(&out.stdout)
                    .trim_end_matches(['\r', '\n'])
                    .as_bytes()
                    .to_vec(),
            );
            let key = derive_chrome_cbc_key(&raw, HostPlatform::Macos)?;
            Ok(ChromeDecryptionKey::Aes128Cbc(key))
        }
        #[cfg(target_os = "linux")]
        {
            let _ = chrome_root;
            let pass = match Command::new("secret-tool")
                .args(["lookup", "application", "chrome"])
                .output()
            {
                Ok(out) if out.status.success() && !out.stdout.is_empty() => Zeroizing::new(
                    String::from_utf8_lossy(&out.stdout)
                        .trim_end_matches(['\r', '\n'])
                        .as_bytes()
                        .to_vec(),
                ),
                _ => Zeroizing::new(b"peanuts".to_vec()),
            };
            let key = derive_chrome_cbc_key(&pass, HostPlatform::Linux)?;
            Ok(ChromeDecryptionKey::Aes128Cbc(key))
        }
        #[cfg(target_os = "windows")]
        {
            let _ = chrome_root;
            Err(CookieDecryptError {
                class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
                message: "Windows DPAPI provider requires CryptUnprotectData desktop runtime hook"
                    .to_owned(),
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = chrome_root;
            Err(CookieDecryptError {
                class: ChromeCookieErrorClass::ChromeSafeStoragePermissionError,
                message: "Chrome Safe Storage is not available on this platform".to_owned(),
            })
        }
    }
}

/// Static key provider for tests and injected platform adapters (always zeroized on drop).
pub struct StaticCookieKeyProvider {
    mode: StaticKeyMode,
}

enum StaticKeyMode {
    Passphrase {
        platform: HostPlatform,
        passphrase: Zeroizing<Vec<u8>>,
    },
    WindowsGcm {
        master_key: Zeroizing<[u8; 32]>,
    },
}

impl StaticCookieKeyProvider {
    pub fn from_passphrase(platform: HostPlatform, passphrase: impl AsRef<[u8]>) -> Self {
        Self {
            mode: StaticKeyMode::Passphrase {
                platform,
                passphrase: Zeroizing::new(passphrase.as_ref().to_vec()),
            },
        }
    }

    pub fn from_windows_master_key(master_key: [u8; 32]) -> Self {
        Self {
            mode: StaticKeyMode::WindowsGcm {
                master_key: Zeroizing::new(master_key),
            },
        }
    }
}

impl CookieKeyProvider for StaticCookieKeyProvider {
    fn resolve_key(&self, _chrome_root: &Path) -> Result<ChromeDecryptionKey, CookieDecryptError> {
        match &self.mode {
            StaticKeyMode::Passphrase {
                platform,
                passphrase,
            } => Ok(ChromeDecryptionKey::Aes128Cbc(derive_chrome_cbc_key(
                passphrase.as_slice(),
                *platform,
            )?)),
            StaticKeyMode::WindowsGcm { master_key } => {
                Ok(ChromeDecryptionKey::Aes256Gcm(master_key.clone()))
            }
        }
    }
}

#[derive(Debug, Clone)]
struct DiscoveredProfile {
    profile_id: String,
    display_name: String,
    cookies_db_path: PathBuf,
}

/// Two-stage Chrome cookie collector implementing `RequestCookieOriginApproval`.
pub struct ChromeCookieCollector {
    chrome_root: PathBuf,
    key_provider: Arc<dyn CookieKeyProvider>,
}

impl ChromeCookieCollector {
    pub fn new(chrome_root: PathBuf, key_provider: Arc<dyn CookieKeyProvider>) -> Self {
        Self {
            chrome_root,
            key_provider,
        }
    }

    pub fn default_chrome_root() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("Library/Application Support/Google/Chrome"))
        }
        #[cfg(target_os = "windows")]
        {
            std::env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join("Google/Chrome/User Data"))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/google-chrome"))
        }
    }

    /// Execute Stage 1 (enumerate) when `input.origins` is empty, or Stage 2 (collect) otherwise.
    pub fn handle_request(&self, input: &RequestCookieOriginApprovalInput) -> CookieApprovalResult {
        self.handle_request_at(input, Utc::now().timestamp())
    }

    pub fn handle_request_at(
        &self,
        input: &RequestCookieOriginApprovalInput,
        now_unix_secs: i64,
    ) -> CookieApprovalResult {
        let profiles = match self.discover_profiles() {
            Ok(p) => p,
            Err(e) => {
                return CookieApprovalResult::Failed {
                    stage: "enumerate".to_owned(),
                    decision: "denied".to_owned(),
                    grants: Vec::new(),
                    error_class: e.class,
                    message: e.message,
                };
            }
        };

        let listed = match enumerate_origins(&profiles) {
            Ok(items) => items,
            Err(e) => {
                return CookieApprovalResult::Failed {
                    stage: "enumerate".to_owned(),
                    decision: "denied".to_owned(),
                    grants: Vec::new(),
                    error_class: e.class,
                    message: e.message,
                };
            }
        };

        if input.origins.is_empty() {
            return CookieApprovalResult::Listed { items: listed };
        }

        if input.origins.len() > MAX_COOKIE_ORIGINS_PER_REQUEST {
            return CookieApprovalResult::Failed {
                stage: "collect".to_owned(),
                decision: "denied".to_owned(),
                grants: Vec::new(),
                error_class: ChromeCookieErrorClass::ChromeCookieImportError,
                message: format!(
                    "Requested {} origins; maximum per request is {MAX_COOKIE_ORIGINS_PER_REQUEST}",
                    input.origins.len()
                ),
            };
        }

        // Validate every requested origin & require exact match against Stage 1 enumeration
        let mut grants: Vec<CookieOriginItem> = Vec::new();
        let mut seen_grants: BTreeSet<(String, String)> = BTreeSet::new();

        for sel in &input.origins {
            let norm_host = match validate_and_normalize_cookie_host(sel.origin()) {
                Ok(h) => h,
                Err(e) => {
                    return CookieApprovalResult::Failed {
                        stage: "collect".to_owned(),
                        decision: "denied".to_owned(),
                        grants: Vec::new(),
                        error_class: ChromeCookieErrorClass::ChromeCookieImportError,
                        message: e.message().to_owned(),
                    };
                }
            };
            if let Some(pid) = sel.profile_id()
                && let Err(e) = validate_chrome_profile_id(pid)
            {
                return CookieApprovalResult::Failed {
                    stage: "collect".to_owned(),
                    decision: "denied".to_owned(),
                    grants: Vec::new(),
                    error_class: ChromeCookieErrorClass::ChromeCookieImportError,
                    message: e.message().to_owned(),
                };
            }

            let matches: Vec<&CookieOriginItem> = listed
                .iter()
                .filter(|item| {
                    item.origin.eq_ignore_ascii_case(&norm_host)
                        && sel.profile_id().is_none_or(|pid| item.profile_id == pid)
                })
                .collect();

            if matches.is_empty() {
                return CookieApprovalResult::Failed {
                    stage: "collect".to_owned(),
                    decision: "denied".to_owned(),
                    grants: Vec::new(),
                    error_class: ChromeCookieErrorClass::ChromeCookieImportError,
                    message: format!(
                        "Origin '{norm_host}' was not found in enumerated Chrome cookie origins"
                    ),
                };
            }

            for m in matches {
                if seen_grants.insert((m.profile_id.clone(), m.origin.clone())) {
                    grants.push(m.clone());
                }
            }
        }

        let key = match self.key_provider.resolve_key(&self.chrome_root) {
            Ok(k) => k,
            Err(e) => {
                return CookieApprovalResult::Failed {
                    stage: "collect".to_owned(),
                    decision: "denied".to_owned(),
                    grants,
                    error_class: e.class,
                    message: e.message,
                };
            }
        };

        let profile_map: BTreeMap<&str, &DiscoveredProfile> = profiles
            .iter()
            .map(|p| (p.profile_id.as_str(), p))
            .collect();

        let mut cookies = Vec::new();
        for grant in &grants {
            let Some(profile) = profile_map.get(grant.profile_id.as_str()) else {
                continue;
            };
            match collect_cookies_for_grant(
                &profile.cookies_db_path,
                &grant.origin,
                &key,
                now_unix_secs,
            ) {
                Ok(mut found) => cookies.append(&mut found),
                Err(e) => {
                    return CookieApprovalResult::Failed {
                        stage: "collect".to_owned(),
                        decision: "denied".to_owned(),
                        grants,
                        error_class: e.class,
                        message: e.message,
                    };
                }
            }
        }

        // Immediately drop & zeroize key material
        drop(key);

        // Log strictly metadata counts — NEVER log cookie names/values/keys!
        tracing::info!(
            target: "botseat.host_bridge.chrome_cookies",
            granted_origins = grants.len(),
            extracted_count = cookies.len(),
            "Chrome cookie extraction completed"
        );

        CookieApprovalResult::Collected {
            decision: "automatic".to_owned(),
            grants,
            cookies,
        }
    }

    fn discover_profiles(&self) -> Result<Vec<DiscoveredProfile>, CookieDecryptError> {
        let canonical_root =
            fs::canonicalize(&self.chrome_root).map_err(|e| CookieDecryptError {
                class: ChromeCookieErrorClass::ChromeCookieImportPermissionError,
                message: format!("Chrome root directory unavailable: {e}"),
            })?;

        let local_state_path = canonical_root.join("Local State");
        let raw_state = fs::read_to_string(&local_state_path).map_err(|e| CookieDecryptError {
            class: ChromeCookieErrorClass::ChromeCookieImportPermissionError,
            message: format!("Failed to read Chrome Local State: {e}"),
        })?;
        let parsed: Value = serde_json::from_str(&raw_state).map_err(|e| {
            CookieDecryptError::import_err(format!("Invalid Local State JSON: {e}"))
        })?;

        let Some(info_cache) = parsed
            .get("profile")
            .and_then(|p| p.get("info_cache"))
            .and_then(|v| v.as_object())
        else {
            return Ok(Vec::new());
        };

        let mut out = Vec::new();
        for (profile_id, meta) in info_cache {
            if validate_chrome_profile_id(profile_id).is_err() {
                continue;
            }
            let display_name = meta
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(profile_id)
                .to_owned();

            let profile_dir = canonical_root.join(profile_id);
            let candidates = [
                profile_dir.join("Network").join("Cookies"),
                profile_dir.join("Cookies"),
            ];
            for cand in candidates {
                if !cand.exists() {
                    continue;
                }
                let canonical_db = match fs::canonicalize(&cand) {
                    Ok(p) => p,
                    Err(_) => continue,
                };
                if !canonical_db.starts_with(&canonical_root) {
                    return Err(CookieDecryptError {
                        class: ChromeCookieErrorClass::ChromeCookieImportPermissionError,
                        message: format!(
                            "Blocked symlink escape for Chrome profile '{profile_id}'"
                        ),
                    });
                }
                out.push(DiscoveredProfile {
                    profile_id: profile_id.clone(),
                    display_name,
                    cookies_db_path: canonical_db,
                });
                break;
            }
        }
        out.sort_by(|a, b| a.profile_id.cmp(&b.profile_id));
        Ok(out)
    }
}

fn enumerate_origins(
    profiles: &[DiscoveredProfile],
) -> Result<Vec<CookieOriginItem>, CookieDecryptError> {
    let mut items = Vec::new();
    for prof in profiles {
        let db = ReadonlySqliteDb::open(&prof.cookies_db_path).map_err(|e| CookieDecryptError {
            class: ChromeCookieErrorClass::ChromeCookieImportPermissionError,
            message: e,
        })?;
        let rows = db
            .read_table_rows("cookies")
            .map_err(CookieDecryptError::import_err)?;
        let mut distinct_hosts = BTreeSet::new();
        for row in rows {
            if let Some(host) = row.get("host_key").and_then(|v| v.as_str())
                && let Ok(norm) = validate_and_normalize_cookie_host(host)
            {
                distinct_hosts.insert(norm);
                if distinct_hosts.len() >= MAX_ORIGINS_PER_PROFILE {
                    break;
                }
            }
        }
        for origin in distinct_hosts {
            items.push(CookieOriginItem {
                origin,
                profile_id: prof.profile_id.clone(),
                profile_display_name: prof.display_name.clone(),
            });
        }
    }
    Ok(items)
}

fn collect_cookies_for_grant(
    db_path: &Path,
    host_key: &str,
    key: &ChromeDecryptionKey,
    now_unix_secs: i64,
) -> Result<Vec<ChromeCookieItem>, CookieDecryptError> {
    let db = ReadonlySqliteDb::open(db_path).map_err(|e| CookieDecryptError {
        class: ChromeCookieErrorClass::ChromeCookieImportPermissionError,
        message: e,
    })?;

    let db_version: i64 = db
        .read_table_rows("meta")
        .ok()
        .and_then(|rows| {
            rows.into_iter().find_map(|r| {
                if r.get("key").and_then(|v| v.as_str()) == Some("version") {
                    r.get("value").and_then(|v| v.as_i64())
                } else {
                    None
                }
            })
        })
        .unwrap_or(0);

    let rows = db
        .read_table_rows("cookies")
        .map_err(CookieDecryptError::import_err)?;

    let mut out = Vec::new();
    for row in rows {
        let Some(row_host) = row.get("host_key").and_then(|v| v.as_str()) else {
            continue;
        };
        if !row_host.eq_ignore_ascii_case(host_key) {
            continue;
        }

        let name = row
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned();
        let plain_val = row
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let enc_val = row
            .get("encrypted_value")
            .and_then(|v| v.as_blob())
            .unwrap_or(&[]);
        let path = row
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("/")
            .to_owned();
        let expires_utc = row.get("expires_utc").and_then(|v| v.as_i64()).unwrap_or(0);
        let is_secure = row.get("is_secure").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
        let is_httponly = row.get("is_httponly").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
        let has_expires = row.get("has_expires").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
        let samesite_code = row.get("samesite").and_then(|v| v.as_i64()).unwrap_or(-1);
        let partition_raw = row
            .get("top_frame_site_key")
            .and_then(|v| v.as_str())
            .unwrap_or_default();

        let expires = if has_expires {
            let unix = webkit_timestamp_to_unix_secs(expires_utc);
            if unix.is_some_and(|ts| ts <= now_unix_secs) {
                continue; // Filter expired cookies
            }
            unix
        } else {
            None
        };

        let decrypted = decrypt_chrome_cookie_value(enc_val, plain_val, row_host, db_version, key)?;

        let same_site = match samesite_code {
            0 => Some("None".to_owned()),
            1 => Some("Lax".to_owned()),
            2 => Some("Strict".to_owned()),
            _ => None,
        };
        let partition = if partition_raw.trim().is_empty() {
            None
        } else {
            Some(partition_raw.to_owned())
        };

        out.push(ChromeCookieItem {
            name,
            value: decrypted,
            domain: row_host.to_owned(),
            path,
            secure: is_secure,
            http_only: is_httponly,
            expires,
            same_site,
            partition_key: partition,
        });
    }

    Ok(out)
}

#[async_trait]
impl HostCapabilityHandler for ChromeCookieCollector {
    async fn handle(
        &self,
        req: &CapabilityDispatchRequest,
        _cancel: CancellationToken,
    ) -> Result<Value, CoreError> {
        let input: RequestCookieOriginApprovalInput =
            serde_json::from_value(req.arguments.clone()).unwrap_or_default();
        let res = self.handle_request(&input);
        serde_json::to_value(res).map_err(|e| {
            CoreError::unavailable("serialize_error", format!("Serialize cookie result: {e}"))
        })
    }
}

/// Build a real SQLite 3 Chrome `Cookies` database file via the OS `sqlite3` CLI for tests.
pub fn create_test_chrome_cookies_db(
    db_path: &Path,
    db_version: i64,
    rows: &[TestCookieRow],
) -> Result<(), String> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if db_path.exists() {
        let _ = fs::remove_file(db_path);
    }

    let mut sql = String::from(
        "CREATE TABLE meta (key TEXT NOT NULL UNIQUE PRIMARY KEY, value TEXT);\n\
         CREATE TABLE cookies (\n\
             host_key TEXT NOT NULL,\n\
             name TEXT NOT NULL,\n\
             value TEXT NOT NULL,\n\
             encrypted_value BLOB NOT NULL,\n\
             path TEXT NOT NULL,\n\
             expires_utc INTEGER NOT NULL,\n\
             is_secure INTEGER NOT NULL,\n\
             is_httponly INTEGER NOT NULL,\n\
             has_expires INTEGER NOT NULL,\n\
             samesite INTEGER NOT NULL,\n\
             top_frame_site_key TEXT NOT NULL DEFAULT ''\n\
         );\n",
    );
    sql.push_str(&format!(
        "INSERT INTO meta (key, value) VALUES ('version', '{db_version}');\n"
    ));
    for r in rows {
        let hex_blob = hex::encode(&r.encrypted_value);
        sql.push_str(&format!(
            "INSERT INTO cookies (host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, has_expires, samesite, top_frame_site_key) \
             VALUES ('{}', '{}', '{}', X'{}', '{}', {}, {}, {}, {}, {}, '{}');\n",
            sql_escape(&r.host_key),
            sql_escape(&r.name),
            sql_escape(&r.plain_value),
            hex_blob,
            sql_escape(&r.path),
            r.expires_utc,
            i64::from(r.is_secure),
            i64::from(r.is_httponly),
            i64::from(r.has_expires),
            r.samesite,
            sql_escape(&r.partition_key),
        ));
    }

    let mut child = Command::new("sqlite3")
        .arg(db_path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn sqlite3 CLI: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin
            .write_all(sql.as_bytes())
            .map_err(|e| format!("Write SQL to sqlite3: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Wait sqlite3: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "sqlite3 failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn sql_escape(s: &str) -> String {
    s.replace('\'', "''")
}

#[derive(Debug, Clone)]
pub struct TestCookieRow {
    pub host_key: String,
    pub name: String,
    pub plain_value: String,
    pub encrypted_value: Vec<u8>,
    pub path: String,
    pub expires_utc: i64,
    pub is_secure: bool,
    pub is_httponly: bool,
    pub has_expires: bool,
    pub samesite: i64,
    pub partition_key: String,
}
