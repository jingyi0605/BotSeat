//! Space-partitioned encrypted storage manager (`design.md` §4.1).

pub mod crypto;
pub mod db;

use std::path::{Path, PathBuf};

use crate::error::MobileError;
use crate::storage::db::{MetaDb, PartitionDb};
use crate::types::MobileSpaceSession;

const META_ACTIVE_PARTITION_KEY: &str = "active_space_partition_key";
const META_MACHINE_ID_KEY: &str = "persisted_machine_id";
const META_HARDWARE_FINGERPRINT_KEY: &str = "persisted_hardware_fingerprint";
const KV_NOTIFICATION_PRESENCE_SEQ: &str = "notification_presence_seq";

/// Manages the device-level `meta.db` and lazily opened per-partition encrypted stores under
/// `<data_dir>/spaces/<space_partition_key>/`.
pub struct StorageManager {
    data_dir: PathBuf,
    master_key: [u8; 32],
}

impl StorageManager {
    pub fn new(data_dir: impl Into<PathBuf>, master_key: &[u8]) -> Result<Self, MobileError> {
        // Validate master key eagerly through PartitionCipher
        let _ = crypto::PartitionCipher::derive(master_key, "__validate__")?;
        let mut key = [0u8; 32];
        key.copy_from_slice(master_key);
        let dir = data_dir.into();
        std::fs::create_dir_all(dir.join("spaces")).map_err(|e| {
            MobileError::storage(
                "storage_init_failed",
                "初始化本地存储目录失败。",
                format!("Failed creating spaces root directory: {e}"),
            )
        })?;
        Ok(Self {
            data_dir: dir,
            master_key: key,
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn open_meta(&self) -> Result<MetaDb, MobileError> {
        MetaDb::open(&self.data_dir, &self.master_key)
    }

    pub fn open_partition(&self, partition_key: &str) -> Result<PartitionDb, MobileError> {
        validate_partition_key_dirname(partition_key)?;
        PartitionDb::open(&self.data_dir, partition_key, &self.master_key)
    }

    pub fn partition_dir(&self, partition_key: &str) -> PathBuf {
        self.data_dir.join("spaces").join(partition_key)
    }

    pub fn set_active_partition(&self, partition_key: Option<&str>) -> Result<(), MobileError> {
        let meta = self.open_meta()?;
        match partition_key {
            Some(pk) => {
                validate_partition_key_dirname(pk)?;
                meta.put_meta_kv(META_ACTIVE_PARTITION_KEY, pk.as_bytes())
            }
            None => meta.delete_meta_kv(META_ACTIVE_PARTITION_KEY),
        }
    }

    pub fn get_active_partition(&self) -> Result<Option<String>, MobileError> {
        let meta = self.open_meta()?;
        let Some(bytes) = meta.get_meta_kv(META_ACTIVE_PARTITION_KEY)? else {
            return Ok(None);
        };
        let s = String::from_utf8(bytes).map_err(|e| {
            MobileError::storage("corrupt_meta", "活动空间标识损坏。", e.to_string())
        })?;
        Ok(Some(s))
    }

    pub fn get_persisted_machine_id(&self) -> Result<Option<String>, MobileError> {
        let meta = self.open_meta()?;
        let Some(bytes) = meta.get_meta_kv(META_MACHINE_ID_KEY)? else {
            return Ok(None);
        };
        let s = String::from_utf8(bytes)
            .map_err(|e| MobileError::storage("corrupt_meta", "设备标识损坏。", e.to_string()))?;
        Ok(Some(s))
    }

    pub fn set_persisted_machine_id(&self, machine_id: &str) -> Result<(), MobileError> {
        let meta = self.open_meta()?;
        meta.put_meta_kv(META_MACHINE_ID_KEY, machine_id.trim().as_bytes())
    }

    pub fn get_persisted_hardware_fingerprint(&self) -> Result<Option<String>, MobileError> {
        let meta = self.open_meta()?;
        let Some(bytes) = meta.get_meta_kv(META_HARDWARE_FINGERPRINT_KEY)? else {
            return Ok(None);
        };
        let s = String::from_utf8(bytes)
            .map_err(|e| MobileError::storage("corrupt_meta", "硬件指纹损坏。", e.to_string()))?;
        Ok(Some(s))
    }

    pub fn set_persisted_hardware_fingerprint(&self, fp: &str) -> Result<(), MobileError> {
        let meta = self.open_meta()?;
        meta.put_meta_kv(META_HARDWARE_FINGERPRINT_KEY, fp.trim().as_bytes())
    }

    pub fn save_egress_credential(
        &self,
        partition_key: &str,
        machine_id: &str,
        credential: &str,
    ) -> Result<(), MobileError> {
        let part = self.open_partition(partition_key)?;
        part.put_secure_kv(&format!("egress_cred:{machine_id}"), credential.as_bytes())
    }

    pub fn load_egress_credential(
        &self,
        partition_key: &str,
        machine_id: &str,
    ) -> Result<Option<String>, MobileError> {
        let part = self.open_partition(partition_key)?;
        let Some(bytes) = part.get_secure_kv(&format!("egress_cred:{machine_id}"))? else {
            return Ok(None);
        };
        let s = String::from_utf8(bytes).map_err(|e| {
            MobileError::storage("corrupt_egress_cred", "网络共享凭据损坏。", e.to_string())
        })?;
        Ok(Some(s))
    }

    pub fn save_egress_consent(
        &self,
        partition_key: &str,
        server_url: &str,
        deployment_id: &str,
    ) -> Result<(), MobileError> {
        let part = self.open_partition(partition_key)?;
        let key = format!(
            "egress_consent:{}|{}",
            server_url.trim().trim_end_matches('/'),
            deployment_id.trim()
        );
        part.put_secure_kv(&key, b"true")
    }

    pub fn has_egress_consent(
        &self,
        partition_key: &str,
        server_url: &str,
        deployment_id: &str,
    ) -> Result<bool, MobileError> {
        let part = self.open_partition(partition_key)?;
        let key = format!(
            "egress_consent:{}|{}",
            server_url.trim().trim_end_matches('/'),
            deployment_id.trim()
        );
        Ok(part.get_secure_kv(&key)?.as_deref() == Some(b"true"))
    }

    /// Returns a strictly monotonic presence sequence (`max(persisted + 1, now_ms)`) persisted in
    /// the partition's encrypted KV store so server-side `client_seq <= existing` never rejects
    /// presence updates after an app restart.
    pub fn next_presence_seq(&self, partition_key: &str, now_ms: i64) -> Result<i64, MobileError> {
        let part = self.open_partition(partition_key)?;
        let prev = match part.get_secure_kv(KV_NOTIFICATION_PRESENCE_SEQ)? {
            Some(bytes) => String::from_utf8(bytes)
                .ok()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0),
            None => 0,
        };
        let next = prev.saturating_add(1).max(now_ms.max(1));
        part.put_secure_kv(KV_NOTIFICATION_PRESENCE_SEQ, next.to_string().as_bytes())?;
        Ok(next)
    }

    /// Store a UTF-8 string value inside the active partition's AES-256-GCM `secure_kv` table
    /// under the reserved `client_kv:` namespace (isolated from internal keys like `session_token`).
    pub fn put_client_kv(
        &self,
        partition_key: &str,
        key: &str,
        value: &str,
    ) -> Result<(), MobileError> {
        let prefixed = client_kv_prefixed_key(key)?;
        let part = self.open_partition(partition_key)?;
        part.put_secure_kv(&prefixed, value.as_bytes())
    }

    /// Read a UTF-8 string value from the active partition's AES-256-GCM `secure_kv` table
    /// under the reserved `client_kv:` namespace.
    pub fn get_client_kv(
        &self,
        partition_key: &str,
        key: &str,
    ) -> Result<Option<String>, MobileError> {
        let prefixed = client_kv_prefixed_key(key)?;
        let part = self.open_partition(partition_key)?;
        let Some(bytes) = part.get_secure_kv(&prefixed)? else {
            return Ok(None);
        };
        let s = String::from_utf8(bytes).map_err(|e| {
            MobileError::storage("corrupt_client_kv", "本地加密键值损坏。", e.to_string())
        })?;
        Ok(Some(s))
    }

    /// Delete a key from the active partition's `secure_kv` table under the `client_kv:` namespace.
    pub fn delete_client_kv(&self, partition_key: &str, key: &str) -> Result<(), MobileError> {
        let prefixed = client_kv_prefixed_key(key)?;
        let part = self.open_partition(partition_key)?;
        part.delete_secure_kv(&prefixed)
    }

    pub fn save_session(
        &self,
        session: &MobileSpaceSession,
        token: Option<&str>,
        set_active: bool,
    ) -> Result<(), MobileError> {
        validate_partition_key_dirname(&session.space_partition_key)?;
        let meta = self.open_meta()?;
        meta.upsert_saved_space(session)?;
        let part = self.open_partition(&session.space_partition_key)?;
        if let Some(tok) = token {
            part.put_secure_kv("session_token", tok.as_bytes())?;
        }
        if set_active {
            meta.put_meta_kv(
                META_ACTIVE_PARTITION_KEY,
                session.space_partition_key.as_bytes(),
            )?;
        }
        Ok(())
    }

    pub fn load_session_token(&self, partition_key: &str) -> Result<Option<String>, MobileError> {
        let part = self.open_partition(partition_key)?;
        let Some(bytes) = part.get_secure_kv("session_token")? else {
            return Ok(None);
        };
        let s = String::from_utf8(bytes)
            .map_err(|e| MobileError::storage("corrupt_token", "会话凭据损坏。", e.to_string()))?;
        Ok(Some(s))
    }

    /// Completely wipe a space partition (DB + WAL/SHM + attachment cache + metadata index)
    /// for clean enterprise exit with zero residue (`design.md` §4.1).
    pub fn wipe_partition(&self, partition_key: &str) -> Result<(), MobileError> {
        validate_partition_key_dirname(partition_key)?;
        let meta = self.open_meta()?;
        meta.remove_saved_space(partition_key)?;
        if self.get_active_partition()?.as_deref() == Some(partition_key) {
            meta.delete_meta_kv(META_ACTIVE_PARTITION_KEY)?;
        }
        let dir = self.partition_dir(partition_key);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| {
                MobileError::storage(
                    "wipe_partition_failed",
                    "清理空间本地数据失败。",
                    format!("Failed wiping partition directory: {e}"),
                )
            })?;
        }
        Ok(())
    }
}

fn validate_partition_key_dirname(partition_key: &str) -> Result<(), MobileError> {
    let valid = !partition_key.is_empty()
        && partition_key.len() <= 128
        && partition_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !valid {
        return Err(MobileError::validation(
            "invalid_partition_key",
            "空间分区键格式无效。",
            format!("Invalid partition key dirname: {partition_key}"),
        ));
    }
    Ok(())
}

fn client_kv_prefixed_key(key: &str) -> Result<String, MobileError> {
    let trimmed = key.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    if !valid {
        return Err(MobileError::validation(
            "invalid_secure_kv_key",
            "加密存储键名无效。",
            format!("Invalid client secure_kv key: {key}"),
        ));
    }
    Ok(format!("client_kv:{trimmed}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::compute_space_partition_key;
    use crate::types::{
        DraftPayload, EnterpriseConnectionState, MobileSpaceKind, SpaceModelPolicy,
        WebProvidersPolicy,
    };

    #[test]
    fn physical_isolation_ciphertext_on_disk_and_enterprise_wipe() {
        let tmp = tempfile::tempdir().unwrap();
        let master = [0x99u8; 32];
        let mgr = StorageManager::new(tmp.path(), &master).unwrap();

        let p_personal = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev",
            None,
            Some("user-a"),
        )
        .unwrap();
        let p_personal_b = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev",
            None,
            Some("user-b"),
        )
        .unwrap();
        let p_ent = compute_space_partition_key(
            MobileSpaceKind::Enterprise,
            "https://hub.corp.example",
            Some("ent-1"),
            Some("emp-1"),
        )
        .unwrap();

        assert_ne!(p_personal.sha256, p_personal_b.sha256);
        assert_ne!(p_personal.sha256, p_ent.sha256);

        let ent_session = MobileSpaceSession {
            space_partition_key: p_ent.sha256.clone(),
            server_url: "https://hub.corp.example".to_owned(),
            space_kind: MobileSpaceKind::Enterprise,
            user_id: "emp-1".to_owned(),
            username: Some("emp1".to_owned()),
            display_name: None,
            enterprise_id: Some("ent-1".to_owned()),
            enterprise_name: Some("Corp".to_owned()),
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::enterprise(WebProvidersPolicy::Hidden),
            has_token: true,
        };
        mgr.save_session(&ent_session, Some("SECRET_ENTERPRISE_TOKEN_XYZ"), true)
            .unwrap();

        let db_ent = mgr.open_partition(&p_ent.sha256).unwrap();
        db_ent
            .save_draft(
                "ch-1",
                &DraftPayload {
                    text: "CONFIDENTIAL_ENTERPRISE_DRAFT_999".to_owned(),
                    attachments: vec![],
                    reply_to_message_id: None,
                    is_fork: false,
                    updated_at_ms: 1000,
                    extra_json: None,
                },
            )
            .unwrap();

        // Separate personal partition does NOT see enterprise draft or token
        let db_personal = mgr.open_partition(&p_personal.sha256).unwrap();
        assert!(db_personal.load_draft("ch-1").unwrap().is_none());
        assert!(
            db_personal
                .get_secure_kv("session_token")
                .unwrap()
                .is_none()
        );

        // Inspect raw projection.db bytes on disk: ZERO plaintext secrets or drafts!
        let raw_bytes = std::fs::read(db_ent.db_path()).unwrap();
        let raw_lossy = String::from_utf8_lossy(&raw_bytes);
        assert!(!raw_lossy.contains("SECRET_ENTERPRISE_TOKEN_XYZ"));
        assert!(!raw_lossy.contains("CONFIDENTIAL_ENTERPRISE_DRAFT_999"));

        // Wipe enterprise partition -> directory and saved_space entry completely removed
        drop(db_ent);
        mgr.wipe_partition(&p_ent.sha256).unwrap();
        assert!(!mgr.partition_dir(&p_ent.sha256).exists());
        assert!(mgr.get_active_partition().unwrap().is_none());
        assert!(
            mgr.open_meta()
                .unwrap()
                .get_saved_space(&p_ent.sha256)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn presence_seq_monotonic_across_restarts_and_egress_secrets_encrypted() {
        let tmp = tempfile::tempdir().unwrap();
        let master = [0x42u8; 32];
        let pk = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev",
            None,
            Some("u-1"),
        )
        .unwrap()
        .sha256;

        {
            let mgr = StorageManager::new(tmp.path(), &master).unwrap();
            let s1 = mgr.next_presence_seq(&pk, 1_700_000_000_000).unwrap();
            assert_eq!(s1, 1_700_000_000_000);
            // Clock skew backward must still increment strictly monotonically
            let s2 = mgr.next_presence_seq(&pk, 1_600_000_000_000).unwrap();
            assert_eq!(s2, 1_700_000_000_001);

            mgr.save_egress_credential(&pk, "mid-1", "SECRET_MACHINE_CRED_42")
                .unwrap();
            mgr.save_egress_consent(&pk, "https://home.botseat.dev/", "dep-9")
                .unwrap();
        }

        // Re-open StorageManager simulating full app restart
        let mgr2 = StorageManager::new(tmp.path(), &master).unwrap();
        let s3 = mgr2.next_presence_seq(&pk, 1_500_000_000_000).unwrap();
        assert_eq!(s3, 1_700_000_000_002);
        assert_eq!(
            mgr2.load_egress_credential(&pk, "mid-1")
                .unwrap()
                .as_deref(),
            Some("SECRET_MACHINE_CRED_42")
        );
        assert!(
            mgr2.has_egress_consent(&pk, "https://home.botseat.dev", "dep-9")
                .unwrap()
        );

        let raw = std::fs::read(mgr2.open_partition(&pk).unwrap().db_path()).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("SECRET_MACHINE_CRED_42"));
    }

    #[test]
    fn client_secure_kv_persists_encrypted_across_restart_and_isolates_internal_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let master = [0x77u8; 32];
        let pk = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev",
            None,
            Some("u-oauth"),
        )
        .unwrap()
        .sha256;

        let payload = r#"{"st_secret_123":{"connectionId":"conn-99","createdAtMs":1700000000000}}"#;
        {
            let mgr = StorageManager::new(tmp.path(), &master).unwrap();
            let part = mgr.open_partition(&pk).unwrap();
            part.put_secure_kv("session_token", b"INTERNAL_SESSION_TOKEN")
                .unwrap();
            drop(part);

            // Writing a client_kv key named "session_token" cannot overwrite internal session_token
            mgr.put_client_kv(&pk, "session_token", "client-val")
                .unwrap();
            assert_eq!(
                mgr.load_session_token(&pk).unwrap().as_deref(),
                Some("INTERNAL_SESSION_TOKEN")
            );

            mgr.put_client_kv(&pk, "plugin_oauth_states_v1", payload)
                .unwrap();
            assert!(mgr.put_client_kv(&pk, "../escape", "bad").is_err());
        }

        // Cold restart: reopen StorageManager from disk
        let mgr2 = StorageManager::new(tmp.path(), &master).unwrap();
        assert_eq!(
            mgr2.get_client_kv(&pk, "plugin_oauth_states_v1")
                .unwrap()
                .as_deref(),
            Some(payload)
        );
        let raw = std::fs::read(mgr2.open_partition(&pk).unwrap().db_path()).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("st_secret_123"));
        assert!(!String::from_utf8_lossy(&raw).contains("conn-99"));

        mgr2.delete_client_kv(&pk, "plugin_oauth_states_v1")
            .unwrap();
        assert!(
            mgr2.get_client_kv(&pk, "plugin_oauth_states_v1")
                .unwrap()
                .is_none()
        );
    }
}
