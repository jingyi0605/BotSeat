//! Per-bot `agent-store` manager supporting deterministic `ETag` (`If-None-Match` -> `304`),
//! unknown-directory quarantine (`reconcile`), and atomic deletion (`FP-055`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::lifecycle::atomic_write_json;
use crate::paths::validate_safe_segment;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStoreEntry {
    pub bot_id: String,
    pub state: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStoresList {
    pub etag: String,
    pub stores: Vec<AgentStoreEntry>,
}

pub struct AgentStoreManager {
    root: PathBuf,
    quarantine_root: PathBuf,
}

impl AgentStoreManager {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        let quarantine_root = root.join(".quarantine");
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            quarantine_root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn list_with_etag(&self) -> Result<AgentStoresList, String> {
        let mut stores = Vec::new();
        if self.root.is_dir() {
            let mut dirs: Vec<String> = fs::read_dir(&self.root)
                .map_err(|e| e.to_string())?
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') || !e.path().is_dir() {
                        None
                    } else {
                        Some(name)
                    }
                })
                .collect();
            dirs.sort();

            for bot_id in dirs {
                let state_path = self.root.join(&bot_id).join("state.json");
                let state = if state_path.is_file() {
                    fs::read_to_string(&state_path)
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_else(|| serde_json::json!({}))
                } else {
                    serde_json::json!({})
                };
                stores.push(AgentStoreEntry { bot_id, state });
            }
        }
        let encoded = serde_json::to_vec(&stores).map_err(|e| e.to_string())?;
        let etag = format!("\"{}\"", hex::encode(Sha256::digest(&encoded)));
        Ok(AgentStoresList { etag, stores })
    }

    pub fn put_store(&self, bot_id: &str, state: &Value) -> Result<(), String> {
        validate_safe_segment(bot_id, "botId").map_err(|e| e.message().to_owned())?;
        let dir = self.root.join(bot_id);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        atomic_write_json(&dir.join("state.json"), state)
    }

    pub fn delete_store(&self, bot_id: &str) -> Result<bool, String> {
        validate_safe_segment(bot_id, "botId").map_err(|e| e.message().to_owned())?;
        let dir = self.root.join(bot_id);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Quarantine any bot directories not present in `known_bot_ids` (`POST /v1/agent-stores/reconcile`).
    pub fn reconcile(&self, known_bot_ids: &[String]) -> Result<Vec<String>, String> {
        let known: BTreeSet<&str> = known_bot_ids.iter().map(String::as_str).collect();
        let mut quarantined = Vec::new();
        if !self.root.is_dir() {
            return Ok(quarantined);
        }
        for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !entry.path().is_dir() {
                continue;
            }
            if !known.contains(name.as_str()) {
                fs::create_dir_all(&self.quarantine_root).map_err(|e| e.to_string())?;
                let dst = self
                    .quarantine_root
                    .join(format!("{name}-{}", uuid::Uuid::now_v7()));
                fs::rename(entry.path(), &dst).map_err(|e| e.to_string())?;
                quarantined.push(name);
            }
        }
        quarantined.sort();
        Ok(quarantined)
    }

    pub fn wipe_all(&self) -> Result<(), String> {
        if self.root.exists() {
            fs::remove_dir_all(&self.root).map_err(|e| e.to_string())?;
        }
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        Ok(())
    }
}
