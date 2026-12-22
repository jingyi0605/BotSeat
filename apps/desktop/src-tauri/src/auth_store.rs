use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use keyring::Entry;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

const KEYRING_SERVICE: &str = "dev.botseat.desktop";
const KEYRING_VAULT_ACCOUNT: &str = "auth-sessions-v1";
const LOCAL_AUTH_FILE_NAME: &str = "auth-sessions.json";
const AUTH_VAULT_VERSION: u32 = 1;
const MAX_SCOPE_LEN: usize = 256;
const MAX_TOKEN_LEN: usize = 16_384;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct AuthTokenVault {
    version: u32,
    tokens: BTreeMap<String, String>,
}

impl Default for AuthTokenVault {
    fn default() -> Self {
        Self {
            version: AUTH_VAULT_VERSION,
            tokens: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthStoreBackend {
    /// Single consolidated OS Keyring entry (`dev.botseat.desktop` / `auth-sessions-v1`).
    /// Used only for formally signed Release builds.
    Keyring,
    /// App-internal `0600` JSON file (`<appData>/auth-sessions.json`).
    /// Used for debug/dev builds and unsigned or ad-hoc signed macOS builds.
    LocalFile(PathBuf),
}

trait VaultStorage: Send + Sync {
    fn load_raw(&self) -> DesktopResult<Option<String>>;
    fn save_raw(&self, payload: &str) -> DesktopResult<()>;
    fn delete_raw(&self) -> DesktopResult<()>;
}

struct KeyringVault;

impl KeyringVault {
    fn entry() -> DesktopResult<Entry> {
        Entry::new(KEYRING_SERVICE, KEYRING_VAULT_ACCOUNT).map_err(|e| {
            DesktopError::keyring(format!("Failed to initialize OS keyring entry: {e}"))
        })
    }
}

impl VaultStorage for KeyringVault {
    fn load_raw(&self) -> DesktopResult<Option<String>> {
        let entry = Self::entry()?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(DesktopError::keyring(format!(
                "Failed to read credential from OS keyring: {err}"
            ))),
        }
    }

    fn save_raw(&self, payload: &str) -> DesktopResult<()> {
        let entry = Self::entry()?;
        entry
            .set_password(payload)
            .map_err(|e| DesktopError::keyring(format!("Failed to store credential: {e}")))
    }

    fn delete_raw(&self) -> DesktopResult<()> {
        let entry = Self::entry()?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(DesktopError::keyring(format!(
                "Failed to clear credential from OS keyring: {err}"
            ))),
        }
    }
}

struct LocalFileVault {
    path: PathBuf,
}

impl VaultStorage for LocalFileVault {
    fn load_raw(&self) -> DesktopResult<Option<String>> {
        match fs::read_to_string(&self.path) {
            Ok(raw) => Ok(Some(raw)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(DesktopError::storage(format!(
                "Failed to read local auth store: {err}"
            ))),
        }
    }

    fn save_raw(&self, payload: &str) -> DesktopResult<()> {
        write_atomic_0600(&self.path, payload.as_bytes())
    }

    fn delete_raw(&self) -> DesktopResult<()> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(DesktopError::storage(format!(
                "Failed to clear local auth store: {err}"
            ))),
        }
    }
}

pub struct AuthStore {
    backend: AuthStoreBackend,
    storage: Box<dyn VaultStorage>,
    lock: Mutex<()>,
}

impl AuthStore {
    pub fn from_app(app: &AppHandle) -> Self {
        let base_dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        let local_path = base_dir.join(LOCAL_AUTH_FILE_NAME);
        let backend = select_backend(local_path);
        match &backend {
            AuthStoreBackend::Keyring => {
                tracing::info!(
                    service = KEYRING_SERVICE,
                    account = KEYRING_VAULT_ACCOUNT,
                    "Initialized desktop auth store using single-entry OS keyring"
                );
            }
            AuthStoreBackend::LocalFile(path) => {
                tracing::info!(
                    path = %path.display(),
                    "Initialized desktop auth store using local 0600 file"
                );
            }
        }
        Self::from_backend(backend)
    }

    pub fn from_backend(backend: AuthStoreBackend) -> Self {
        let storage: Box<dyn VaultStorage> = match &backend {
            AuthStoreBackend::Keyring => Box::new(KeyringVault),
            AuthStoreBackend::LocalFile(path) => Box::new(LocalFileVault { path: path.clone() }),
        };
        Self {
            backend,
            storage,
            lock: Mutex::new(()),
        }
    }

    pub fn backend(&self) -> &AuthStoreBackend {
        &self.backend
    }

    pub fn read(&self, scope: &str) -> DesktopResult<Option<String>> {
        let valid_scope = validate_scope(scope)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DesktopError::storage("Auth store mutex poisoned"))?;
        let Some(raw) = self.storage.load_raw()? else {
            return Ok(None);
        };
        let Some(vault) = decode_vault(&raw) else {
            tracing::warn!("Ignoring malformed auth token vault payload");
            return Ok(None);
        };
        Ok(vault.tokens.get(valid_scope).cloned())
    }

    pub fn write(&self, scope: &str, token: &str) -> DesktopResult<()> {
        let valid_scope = validate_scope(scope)?;
        if token.is_empty() || token.len() > MAX_TOKEN_LEN {
            return Err(DesktopError::invalid_input(
                "Auth token must be 1..=16384 bytes",
            ));
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DesktopError::storage("Auth store mutex poisoned"))?;
        let mut vault = match self.storage.load_raw()? {
            Some(raw) => decode_vault(&raw).unwrap_or_default(),
            None => AuthTokenVault::default(),
        };
        vault
            .tokens
            .insert(valid_scope.to_string(), token.to_string());
        let encoded = encode_vault(&vault)?;
        self.storage.save_raw(&encoded)
    }

    pub fn clear(&self, scope: &str) -> DesktopResult<()> {
        let valid_scope = validate_scope(scope)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DesktopError::storage("Auth store mutex poisoned"))?;
        let Some(raw) = self.storage.load_raw()? else {
            return Ok(());
        };
        let Some(mut vault) = decode_vault(&raw) else {
            return self.storage.delete_raw();
        };
        if vault.tokens.remove(valid_scope).is_none() {
            return Ok(());
        }
        if vault.tokens.is_empty() {
            self.storage.delete_raw()
        } else {
            let encoded = encode_vault(&vault)?;
            self.storage.save_raw(&encoded)
        }
    }
}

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

fn encode_vault(vault: &AuthTokenVault) -> DesktopResult<String> {
    serde_json::to_string(vault)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize auth token vault: {e}")))
}

fn decode_vault(raw: &str) -> Option<AuthTokenVault> {
    let parsed: AuthTokenVault = serde_json::from_str(raw).ok()?;
    if parsed.version != AUTH_VAULT_VERSION {
        return None;
    }
    Some(parsed)
}

fn select_backend(local_path: PathBuf) -> AuthStoreBackend {
    if cfg!(debug_assertions) {
        return AuthStoreBackend::LocalFile(local_path);
    }

    #[cfg(target_os = "macos")]
    {
        if is_current_exe_formally_signed() {
            AuthStoreBackend::Keyring
        } else {
            AuthStoreBackend::LocalFile(local_path)
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = local_path;
        AuthStoreBackend::Keyring
    }
}

#[cfg(target_os = "macos")]
fn is_current_exe_formally_signed() -> bool {
    let Ok(exe_path) = std::env::current_exe() else {
        return false;
    };
    let Ok(output) = std::process::Command::new("/usr/bin/codesign")
        .arg("-dvv")
        .arg("--")
        .arg(&exe_path)
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_macos_codesign_is_formal(&stderr)
}

/// Evaluates `codesign -dvv` stderr output to distinguish formally signed macOS bundles
/// (e.g. Apple Developer ID / Mac App Store with a real Team ID and Authority) from
/// unsigned, ad-hoc signed, or self-signed development binaries.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_macos_codesign_is_formal(output: &str) -> bool {
    let mut has_authority = false;
    let mut has_team_id = false;
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line == "Signature=adhoc" {
            return false;
        }
        if let Some(flags_part) = line.split("flags=").nth(1) {
            if flags_part.contains("adhoc") {
                return false;
            }
        }
        if let Some(authority) = line.strip_prefix("Authority=") {
            if !authority.trim().is_empty() {
                has_authority = true;
            }
        }
        if let Some(team_id) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = team_id.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("not set") {
                has_team_id = true;
            }
        }
    }
    has_authority && has_team_id
}

fn write_atomic_0600(path: &Path, data: &[u8]) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DesktopError::storage(format!("Failed to create auth store dir: {e}")))?;
    }
    let tmp_path = path.with_extension("json.next");

    let mut opts = OpenOptions::new();
    opts.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| DesktopError::storage(format!("Failed to open temp auth store file: {e}")))?;
    file.write_all(data)
        .map_err(|e| DesktopError::storage(format!("Failed to write temp auth store file: {e}")))?;
    file.sync_all()
        .map_err(|e| DesktopError::storage(format!("Failed to flush temp auth store file: {e}")))?;
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }

    fs::rename(&tmp_path, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit auth store file: {e}")))?;
    Ok(())
}

#[tauri::command]
pub fn auth_store_read(
    window: WebviewWindow,
    store: State<'_, AuthStore>,
    scope: String,
) -> DesktopResult<Option<String>> {
    ensure_main_window(&window, "auth_store_read")?;
    store.read(&scope)
}

#[tauri::command]
pub fn auth_store_write(
    window: WebviewWindow,
    store: State<'_, AuthStore>,
    scope: String,
    token: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "auth_store_write")?;
    store.write(&scope, &token)
}

#[tauri::command]
pub fn auth_store_clear(
    window: WebviewWindow,
    store: State<'_, AuthStore>,
    scope: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "auth_store_clear")?;
    store.clear(&scope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[derive(Default)]
    struct MemoryVault {
        slot: Mutex<Option<String>>,
    }

    impl VaultStorage for MemoryVault {
        fn load_raw(&self) -> DesktopResult<Option<String>> {
            Ok(self.slot.lock().unwrap().clone())
        }

        fn save_raw(&self, payload: &str) -> DesktopResult<()> {
            *self.slot.lock().unwrap() = Some(payload.to_string());
            Ok(())
        }

        fn delete_raw(&self) -> DesktopResult<()> {
            *self.slot.lock().unwrap() = None;
            Ok(())
        }
    }

    fn make_memory_store() -> (AuthStore, std::sync::Arc<MemoryVault>) {
        struct ArcVault(std::sync::Arc<MemoryVault>);
        impl VaultStorage for ArcVault {
            fn load_raw(&self) -> DesktopResult<Option<String>> {
                self.0.load_raw()
            }
            fn save_raw(&self, payload: &str) -> DesktopResult<()> {
                self.0.save_raw(payload)
            }
            fn delete_raw(&self) -> DesktopResult<()> {
                self.0.delete_raw()
            }
        }
        let vault = std::sync::Arc::new(MemoryVault::default());
        let store = AuthStore {
            backend: AuthStoreBackend::Keyring,
            storage: Box::new(ArcVault(vault.clone())),
            lock: Mutex::new(()),
        };
        (store, vault)
    }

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

    #[test]
    fn local_file_store_persists_multiple_scopes_with_0600_and_cleans_up() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(LOCAL_AUTH_FILE_NAME);
        let store = AuthStore::from_backend(AuthStoreBackend::LocalFile(path.clone()));

        assert_eq!(
            store
                .read("personal|http://127.0.0.1:8787|session")
                .unwrap(),
            None
        );

        store
            .write("personal|http://127.0.0.1:8787|session", "tok-personal")
            .unwrap();
        store
            .write("enterprise|https://hub.example.com|ent1|session", "tok-ent")
            .unwrap();

        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Reload via a fresh store instance pointing to the same file
        let reloaded = AuthStore::from_backend(AuthStoreBackend::LocalFile(path.clone()));
        assert_eq!(
            reloaded
                .read("personal|http://127.0.0.1:8787|session")
                .unwrap(),
            Some("tok-personal".to_string())
        );
        assert_eq!(
            reloaded
                .read("enterprise|https://hub.example.com|ent1|session")
                .unwrap(),
            Some("tok-ent".to_string())
        );

        // Clearing one scope preserves the other
        reloaded
            .clear("personal|http://127.0.0.1:8787|session")
            .unwrap();
        assert_eq!(
            reloaded
                .read("personal|http://127.0.0.1:8787|session")
                .unwrap(),
            None
        );
        assert_eq!(
            reloaded
                .read("enterprise|https://hub.example.com|ent1|session")
                .unwrap(),
            Some("tok-ent".to_string())
        );
        assert!(path.exists());

        // Clearing the final scope deletes the file cleanly
        reloaded
            .clear("enterprise|https://hub.example.com|ent1|session")
            .unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn consolidated_vault_stores_all_servers_in_single_entry() {
        let (store, raw_vault) = make_memory_store();

        store
            .write("personal|http://127.0.0.1:8787|session", "t1")
            .unwrap();
        store
            .write("personal|https://home.botseat.dev|session", "t2")
            .unwrap();
        store
            .write("enterprise|https://hub.corp.test|e1|session", "t3")
            .unwrap();

        let serialized = raw_vault.slot.lock().unwrap().clone().unwrap();
        let parsed = decode_vault(&serialized).unwrap();
        assert_eq!(parsed.version, AUTH_VAULT_VERSION);
        assert_eq!(parsed.tokens.len(), 3);
        assert_eq!(
            parsed.tokens.get("personal|http://127.0.0.1:8787|session"),
            Some(&"t1".to_string())
        );
        assert_eq!(
            parsed
                .tokens
                .get("enterprise|https://hub.corp.test|e1|session"),
            Some(&"t3".to_string())
        );

        // Overwrite existing token in place
        store
            .write("personal|http://127.0.0.1:8787|session", "t1-refreshed")
            .unwrap();
        assert_eq!(
            store
                .read("personal|http://127.0.0.1:8787|session")
                .unwrap(),
            Some("t1-refreshed".to_string())
        );

        // Clear all entries deletes the single underlying slot
        store
            .clear("personal|http://127.0.0.1:8787|session")
            .unwrap();
        store
            .clear("personal|https://home.botseat.dev|session")
            .unwrap();
        store
            .clear("enterprise|https://hub.corp.test|e1|session")
            .unwrap();
        assert!(raw_vault.slot.lock().unwrap().is_none());
    }

    #[test]
    fn recovers_gracefully_from_corrupt_vault_payload() {
        let (store, raw_vault) = make_memory_store();
        *raw_vault.slot.lock().unwrap() = Some("not-valid-json".to_string());

        assert_eq!(
            store
                .read("personal|http://127.0.0.1:8787|session")
                .unwrap(),
            None
        );

        store
            .write("personal|http://127.0.0.1:8787|session", "fresh-token")
            .unwrap();
        assert_eq!(
            store
                .read("personal|http://127.0.0.1:8787|session")
                .unwrap(),
            Some("fresh-token".to_string())
        );

        *raw_vault.slot.lock().unwrap() = Some("{\"version\":99,\"tokens\":{}}".to_string());
        store
            .clear("personal|http://127.0.0.1:8787|session")
            .unwrap();
        assert!(raw_vault.slot.lock().unwrap().is_none());
    }

    #[test]
    fn rejects_empty_and_overlong_tokens() {
        let (store, _) = make_memory_store();
        assert!(
            store
                .write("personal|http://127.0.0.1:8787|session", "")
                .is_err()
        );
        assert!(
            store
                .write(
                    "personal|http://127.0.0.1:8787|session",
                    &"x".repeat(MAX_TOKEN_LEN + 1)
                )
                .is_err()
        );
    }

    #[test]
    fn debug_builds_always_select_local_file_backend() {
        if cfg!(debug_assertions) {
            let path = PathBuf::from("/tmp/botseat-auth-test.json");
            assert_eq!(
                select_backend(path.clone()),
                AuthStoreBackend::LocalFile(path)
            );
        }
    }

    #[test]
    fn distinguishes_formally_signed_macos_bundles_from_adhoc_and_unsigned() {
        let developer_id = r#"
Executable=/Applications/BotSeat.app/Contents/MacOS/botseat-desktop
Identifier=dev.botseat.desktop
Format=app bundle with Mach-O universal (x86_64 arm64)
CodeDirectory v=20500 size=12345 flags=0x10000(runtime) hashes=123+7 location=embedded
Authority=Developer ID Application: Example Corp (AB12CD34EF)
Authority=Developer ID Certification Authority
Authority=Apple Root CA
TeamIdentifier=AB12CD34EF
"#;
        assert!(parse_macos_codesign_is_formal(developer_id));

        let adhoc_linker_signed = r#"
Executable=/Users/dev/botseat-rs/apps/desktop/src-tauri/target/debug/botseat-desktop
Identifier=botseat_desktop-26e875661d6efd43
CodeDirectory v=20400 size=458041 flags=0x20002(adhoc,linker-signed) hashes=14310+0 location=embedded
Signature=adhoc
TeamIdentifier=not set
"#;
        assert!(!parse_macos_codesign_is_formal(adhoc_linker_signed));

        let self_signed_no_team = r#"
Executable=/Users/dev/BotSeat.app/Contents/MacOS/botseat-desktop
Identifier=dev.botseat.desktop
CodeDirectory v=20400 size=1000 flags=0x0(none) hashes=10+2 location=embedded
Authority=Local Dev Cert
TeamIdentifier=not set
"#;
        assert!(!parse_macos_codesign_is_formal(self_signed_no_team));

        assert!(!parse_macos_codesign_is_formal(""));
    }
}
