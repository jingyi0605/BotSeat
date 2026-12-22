//! Per-bot conversation transcript mirror (`GET/PUT/DELETE /v1/transcripts/:botId`, `FP-055`).

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

use crate::lifecycle::atomic_write_json;
use crate::paths::validate_safe_segment;

pub struct TranscriptMirror {
    root: PathBuf,
}

impl TranscriptMirror {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        Ok(Self { root })
    }

    pub fn get(&self, bot_id: &str) -> Result<Option<Value>, String> {
        validate_safe_segment(bot_id, "botId").map_err(|e| e.message().to_owned())?;
        let p = self.root.join(format!("{bot_id}.json"));
        if !p.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&p).map_err(|e| e.to_string())?;
        let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        Ok(Some(val))
    }

    pub fn put(&self, bot_id: &str, payload: &Value) -> Result<(), String> {
        validate_safe_segment(bot_id, "botId").map_err(|e| e.message().to_owned())?;
        let p = self.root.join(format!("{bot_id}.json"));
        atomic_write_json(&p, payload)
    }

    pub fn delete(&self, bot_id: &str) -> Result<bool, String> {
        validate_safe_segment(bot_id, "botId").map_err(|e| e.message().to_owned())?;
        let p = self.root.join(format!("{bot_id}.json"));
        if p.exists() {
            fs::remove_file(&p).map_err(|e| e.to_string())?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn wipe_all(&self) -> Result<(), String> {
        if self.root.exists() {
            fs::remove_dir_all(&self.root).map_err(|e| e.to_string())?;
        }
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        Ok(())
    }
}
