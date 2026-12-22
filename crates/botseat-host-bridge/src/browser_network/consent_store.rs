//! Local per-`(serverUrl, deploymentId)` explicit user consent store (`FP-092`)
//! with serialized persistence to prevent consent/revoke races.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsentEntry {
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ConsentDiskFile {
    entries: BTreeMap<String, ConsentEntry>,
}

/// Serialized local consent ledger keyed strictly by `<normalizedServerUrl>#<deploymentId>`.
pub struct NetworkConsentStore {
    path: PathBuf,
    guard: Mutex<ConsentDiskFile>,
}

impl NetworkConsentStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref().to_path_buf();
        let data = if path.is_file() {
            let raw = fs::read_to_string(&path).map_err(|e| {
                CoreError::unavailable("consent_store_io", format!("Read consent store: {e}"))
            })?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            ConsentDiskFile::default()
        };
        Ok(Self {
            path,
            guard: Mutex::new(data),
        })
    }

    pub fn canonical_key(server_url: &str, deployment_id: Uuid) -> Result<String, CoreError> {
        let parsed = Url::parse(server_url.trim()).map_err(|e| {
            CoreError::validation("invalid_server_url", format!("Invalid serverUrl: {e}"))
        })?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        let host = parsed
            .host_str()
            .ok_or_else(|| CoreError::validation("invalid_server_url", "serverUrl missing host"))?;
        let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        Ok(format!(
            "{scheme}://{}{port_part}#{deployment_id}",
            host.to_ascii_lowercase()
        ))
    }

    pub fn is_consented(&self, server_url: &str, deployment_id: Uuid) -> Result<bool, CoreError> {
        let key = Self::canonical_key(server_url, deployment_id)?;
        let g = self.guard.lock().unwrap_or_else(|e| e.into_inner());
        Ok(g.entries.get(&key).is_some_and(|e| e.enabled))
    }

    pub fn set_consent(
        &self,
        server_url: &str,
        deployment_id: Uuid,
        enabled: bool,
    ) -> Result<(), CoreError> {
        let key = Self::canonical_key(server_url, deployment_id)?;
        let mut g = self.guard.lock().unwrap_or_else(|e| e.into_inner());
        g.entries.insert(
            key,
            ConsentEntry {
                enabled,
                updated_at: Utc::now(),
            },
        );
        persist_atomic(&self.path, &g)
    }

    pub fn revoke(&self, server_url: &str, deployment_id: Uuid) -> Result<(), CoreError> {
        self.set_consent(server_url, deployment_id, false)
    }
}

fn persist_atomic(dest: &Path, data: &ConsentDiskFile) -> Result<(), CoreError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            CoreError::unavailable("consent_store_io", format!("Create consent dir: {e}"))
        })?;
    }
    let tmp = dest.with_extension(format!("tmp.{}", Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| {
        CoreError::unavailable("consent_store_io", format!("Create temp consent file: {e}"))
    })?;
    let bytes = serde_json::to_vec_pretty(data).map_err(|e| {
        CoreError::unavailable("consent_store_io", format!("Serialize consent store: {e}"))
    })?;
    if let Err(e) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::unavailable(
            "consent_store_io",
            format!("Write consent file: {e}"),
        ));
    }
    drop(f);
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        CoreError::unavailable("consent_store_io", format!("Rename consent file: {e}"))
    })
}
