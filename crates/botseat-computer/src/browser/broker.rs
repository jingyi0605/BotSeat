//! Multi-bot live browser state synchronization (`BrowserBroker`) with AES-256-GCM encrypted
//! authority shards (`browser-authority.key` + `browser-authority.json.enc`) and strict
//! `shared` vs `isolated` profile mode enforcement (`FP-050`).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, OsRng, rand_core::RngCore};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Shared vs isolated browser profile mode (`X-BotSeat-Browser-Profile-Mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserProfileMode {
    #[default]
    Shared,
    Isolated,
}

impl BrowserProfileMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Isolated => "isolated",
        }
    }

    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim) {
            None | Some("") | Some("shared") => Ok(Self::Shared),
            Some("isolated") => Ok(Self::Isolated),
            Some(other) => Err(format!(
                "Invalid browserProfileMode '{other}'; expected 'shared' or 'isolated'"
            )),
        }
    }
}

/// Authoritative shared browser login state synced across shared-mode bots every 1.5s.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAuthoritySnapshot {
    pub revision: u64,
    #[serde(default)]
    pub cookies: Vec<Value>,
    #[serde(default)]
    pub local_storage: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub indexed_db: BTreeMap<String, Value>,
    #[serde(default)]
    pub cache_storage: BTreeMap<String, Value>,
    #[serde(default)]
    pub service_workers: Vec<Value>,
}

/// Manages shared encrypted browser authority state and isolated per-bot profile directories.
pub struct BrowserBroker {
    state_dir: PathBuf,
    isolated_root: PathBuf,
    shared_slots_root: PathBuf,
    active_modes: Mutex<HashMap<String, BrowserProfileMode>>,
    authority: Mutex<BrowserAuthoritySnapshot>,
}

impl BrowserBroker {
    pub fn new(state_dir: PathBuf) -> Self {
        let isolated_root = state_dir.join("isolated-browser-profiles");
        let shared_slots_root = state_dir.join("shared-browser-slots");
        let broker = Self {
            state_dir,
            isolated_root,
            shared_slots_root,
            active_modes: Mutex::new(HashMap::new()),
            authority: Mutex::new(BrowserAuthoritySnapshot::default()),
        };
        if let Ok(Some(loaded)) = broker.load_encrypted_authority() {
            *broker.authority.lock().expect("authority mutex") = loaded;
        }
        broker
    }

    /// Resolve a bot's Chromium profile directory while strictly preventing cross-mode mixing.
    pub fn register_bot_profile(
        &self,
        bot_id: &str,
        mode: BrowserProfileMode,
    ) -> Result<PathBuf, String> {
        let mut modes = self.active_modes.lock().expect("modes mutex");
        if let Some(&existing) = modes.get(bot_id)
            && existing != mode
        {
            return Err(format!(
                "Bot '{bot_id}' already registered with browserProfileMode '{}'; refusing to mix with '{}'",
                existing.as_str(),
                mode.as_str()
            ));
        }
        modes.insert(bot_id.to_owned(), mode);

        let dir = match mode {
            BrowserProfileMode::Shared => self.shared_slots_root.join(bot_id),
            BrowserProfileMode::Isolated => self.isolated_root.join(bot_id),
        };
        fs::create_dir_all(&dir).map_err(|e| {
            format!(
                "Failed to create browser profile dir '{}': {e}",
                dir.display()
            )
        })?;
        Ok(dir)
    }

    pub fn isolated_profile_dir(&self, bot_id: &str) -> PathBuf {
        self.isolated_root.join(bot_id)
    }

    /// Merge updated login/storage state from a `shared` bot and persist encrypted authority.
    ///
    /// Strictly refuses any sync request for a bot in `isolated` mode.
    pub fn sync_from_shared_bot(
        &self,
        bot_id: &str,
        delta: BrowserAuthoritySnapshot,
    ) -> Result<BrowserAuthoritySnapshot, String> {
        {
            let modes = self.active_modes.lock().expect("modes mutex");
            if modes.get(bot_id) == Some(&BrowserProfileMode::Isolated) {
                return Err(format!(
                    "Bot '{bot_id}' is in isolated mode and forbidden from accessing shared BrowserBroker"
                ));
            }
        }

        let snap = {
            let mut auth = self.authority.lock().expect("authority mutex");
            auth.revision += 1;
            if !delta.cookies.is_empty() {
                auth.cookies = delta.cookies;
            }
            for (origin, kv) in delta.local_storage {
                auth.local_storage.entry(origin).or_default().extend(kv);
            }
            for (origin, val) in delta.indexed_db {
                auth.indexed_db.insert(origin, val);
            }
            for (origin, val) in delta.cache_storage {
                auth.cache_storage.insert(origin, val);
            }
            if !delta.service_workers.is_empty() {
                auth.service_workers = delta.service_workers;
            }
            auth.clone()
        };

        self.save_encrypted_authority(&snap)?;
        Ok(snap)
    }

    /// Read current shared authority snapshot (forbidden for `isolated` bots).
    pub fn read_shared_authority(&self, bot_id: &str) -> Result<BrowserAuthoritySnapshot, String> {
        let modes = self.active_modes.lock().expect("modes mutex");
        if modes.get(bot_id) == Some(&BrowserProfileMode::Isolated) {
            return Err(format!(
                "Bot '{bot_id}' is in isolated mode and forbidden from reading shared BrowserBroker"
            ));
        }
        Ok(self.authority.lock().expect("authority mutex").clone())
    }

    /// Clear browser state for a single bot (isolated dir or shared slot).
    pub fn clear_bot_state(&self, bot_id: &str) -> Result<(), String> {
        self.active_modes
            .lock()
            .expect("modes mutex")
            .remove(bot_id);
        for dir in [
            self.isolated_root.join(bot_id),
            self.shared_slots_root.join(bot_id),
        ] {
            if dir.exists() {
                fs::remove_dir_all(&dir)
                    .map_err(|e| format!("Failed to remove '{}': {e}", dir.display()))?;
            }
        }
        Ok(())
    }

    /// Clear all browser state across the container (optionally clearing NSS client certs too).
    pub fn clear_all_state(&self, clear_client_certificates: bool) -> Result<(), String> {
        self.active_modes.lock().expect("modes mutex").clear();
        *self.authority.lock().expect("authority mutex") = BrowserAuthoritySnapshot::default();
        for p in [
            self.state_dir.join("browser-authority.json.enc"),
            self.state_dir.join("browser-authority.key"),
        ] {
            if p.exists() {
                fs::remove_file(&p)
                    .map_err(|e| format!("Failed to remove '{}': {e}", p.display()))?;
            }
        }
        for dir in [
            &self.isolated_root,
            &self.shared_slots_root,
            &self.state_dir.join("browser-authority.parts"),
        ] {
            if dir.exists() {
                fs::remove_dir_all(dir)
                    .map_err(|e| format!("Failed to remove '{}': {e}", dir.display()))?;
            }
        }
        if clear_client_certificates {
            let nss = self.state_dir.join("nssdb");
            if nss.exists() {
                fs::remove_dir_all(&nss)
                    .map_err(|e| format!("Failed to clear NSS certs '{}': {e}", nss.display()))?;
            }
        }
        Ok(())
    }

    fn key_path(&self) -> PathBuf {
        self.state_dir.join("browser-authority.key")
    }

    fn enc_path(&self) -> PathBuf {
        self.state_dir.join("browser-authority.json.enc")
    }

    fn load_or_create_key(&self) -> Result<[u8; 32], String> {
        fs::create_dir_all(&self.state_dir)
            .map_err(|e| format!("Failed to create '{}': {e}", self.state_dir.display()))?;
        let kp = self.key_path();
        if kp.is_file() {
            let bytes = fs::read(&kp).map_err(|e| e.to_string())?;
            if bytes.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        fs::write(&kp, key).map_err(|e| format!("Failed to write key '{}': {e}", kp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&kp, fs::Permissions::from_mode(0o600));
        }
        Ok(key)
    }

    fn save_encrypted_authority(&self, snap: &BrowserAuthoritySnapshot) -> Result<(), String> {
        let key = self.load_or_create_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        let mut nonce_bytes = [0u8; 12];
        OsRng.fill_bytes(&mut nonce_bytes);
        let plain = serde_json::to_vec(snap).map_err(|e| e.to_string())?;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plain.as_slice())
            .map_err(|e| format!("Browser authority encrypt failed: {e}"))?;
        let mut blob = Vec::with_capacity(12 + ct.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ct);

        let target = self.enc_path();
        let tmp = target.with_extension("enc.tmp");
        fs::write(&tmp, &blob).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn load_encrypted_authority(&self) -> Result<Option<BrowserAuthoritySnapshot>, String> {
        let enc = self.enc_path();
        let kp = self.key_path();
        if !enc.is_file() || !kp.is_file() {
            return Ok(None);
        }
        let key_bytes = fs::read(&kp).map_err(|e| e.to_string())?;
        let blob = fs::read(&enc).map_err(|e| e.to_string())?;
        if key_bytes.len() != 32 || blob.len() < 12 + 16 {
            return Ok(None);
        }
        let cipher = Aes256Gcm::new_from_slice(&key_bytes).map_err(|e| e.to_string())?;
        let plain = cipher
            .decrypt(Nonce::from_slice(&blob[..12]), &blob[12..])
            .map_err(|e| format!("Browser authority decrypt failed: {e}"))?;
        let snap: BrowserAuthoritySnapshot =
            serde_json::from_slice(&plain).map_err(|e| e.to_string())?;
        Ok(Some(snap))
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }
}
