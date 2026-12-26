//! Persistent local idempotency receipts (`NativeActionReceipts`) for side-effecting host
//! capabilities (`FP-091` `design.md` §2.3.2).
//!
//! Tracks `(botId, callId)` + SHA-256 of canonicalized arguments across 3 states:
//! - `running`: currently executing (reject duplicate concurrent execution)
//! - `completed`: finished with cached JSON result (return cached result if args match, reject if args differ)
//! - `uncertain`: interrupted/disconnected mid-flight (strictly forbid automatic replay)

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use botseat_core::{CoreError, sha256_hex};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const MAX_STORED_RECEIPTS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionReceiptState {
    Running,
    Completed,
    Uncertain,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeActionReceipt {
    pub bot_id: String,
    pub call_id: String,
    pub args_sha256: String,
    pub state: ActionReceiptState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReceiptBeginOutcome {
    /// Fresh call: caller may proceed with executing the host action.
    Execute,
    /// Identical `(botId, callId)` with matching `args_sha256` already completed; return cached output.
    ReplayCached(Value),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ReceiptDiskStore {
    receipts: BTreeMap<String, NativeActionReceipt>,
}

/// Thread-safe, crash-safe file-backed (`0600`, atomic temp+rename) receipt ledger.
pub struct NativeActionReceipts {
    path: PathBuf,
    store: Mutex<ReceiptDiskStore>,
}

impl NativeActionReceipts {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref().to_path_buf();
        let store = if path.is_file() {
            let raw = fs::read_to_string(&path).map_err(|e| {
                CoreError::unavailable(
                    "receipt_store_io",
                    format!("Failed to read receipts file: {e}"),
                )
            })?;
            let mut parsed: ReceiptDiskStore = serde_json::from_str(&raw).unwrap_or_default();
            // Any receipt left `running` across a process crash becomes `uncertain` (never replay!).
            let mut changed = false;
            for rec in parsed.receipts.values_mut() {
                if rec.state == ActionReceiptState::Running {
                    rec.state = ActionReceiptState::Uncertain;
                    rec.updated_at = Utc::now();
                    changed = true;
                }
            }
            if changed {
                let _ = persist_store_atomic(&path, &parsed);
            }
            parsed
        } else {
            ReceiptDiskStore::default()
        };
        Ok(Self {
            path,
            store: Mutex::new(store),
        })
    }

    /// Compute canonical argument fingerprint and begin a new call or return cached completed receipt.
    pub fn begin(
        &self,
        bot_id: &str,
        call_id: &str,
        args: &Value,
    ) -> Result<ReceiptBeginOutcome, CoreError> {
        let key = receipt_key(bot_id, call_id);
        let args_hash = canonical_json_sha256(args);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(existing) = guard.receipts.get(&key) {
            if existing.args_sha256 != args_hash {
                return Err(CoreError::conflict(
                    "action_receipt_args_mismatch",
                    format!(
                        "Call '{call_id}' for bot '{bot_id}' was already recorded with different arguments"
                    ),
                ));
            }
            return match existing.state {
                ActionReceiptState::Completed => Ok(ReceiptBeginOutcome::ReplayCached(
                    existing.result.clone().unwrap_or(Value::Null),
                )),
                ActionReceiptState::Running => Err(CoreError::conflict(
                    "action_receipt_in_flight",
                    format!("Call '{call_id}' for bot '{bot_id}' is currently running"),
                )),
                ActionReceiptState::Uncertain => Err(CoreError::conflict(
                    "action_receipt_uncertain",
                    format!(
                        "Call '{call_id}' for bot '{bot_id}' ended in an uncertain state; automatic replay is forbidden"
                    ),
                )),
            };
        }

        guard.receipts.insert(
            key,
            NativeActionReceipt {
                bot_id: bot_id.to_owned(),
                call_id: call_id.to_owned(),
                args_sha256: args_hash,
                state: ActionReceiptState::Running,
                result: None,
                updated_at: Utc::now(),
            },
        );
        prune_oldest(&mut guard.receipts);
        persist_store_atomic(&self.path, &guard)?;
        Ok(ReceiptBeginOutcome::Execute)
    }

    pub fn mark_completed(
        &self,
        bot_id: &str,
        call_id: &str,
        result: Value,
    ) -> Result<(), CoreError> {
        let key = receipt_key(bot_id, call_id);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.receipts.get_mut(&key) {
            rec.state = ActionReceiptState::Completed;
            rec.result = Some(result);
            rec.updated_at = Utc::now();
            persist_store_atomic(&self.path, &guard)?;
        }
        Ok(())
    }

    pub fn mark_uncertain(&self, bot_id: &str, call_id: &str) -> Result<(), CoreError> {
        let key = receipt_key(bot_id, call_id);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.receipts.get_mut(&key) {
            rec.state = ActionReceiptState::Uncertain;
            rec.updated_at = Utc::now();
            persist_store_atomic(&self.path, &guard)?;
        }
        Ok(())
    }

    /// Remove a `Running` receipt when a call fails strictly before any external side effect
    /// could have started (e.g., validation failure, permission denial, `-1743`, or Messages off),
    /// allowing a subsequent retry with the same `call_id` to proceed cleanly.
    ///
    /// Never removes a `Completed` or `Uncertain` receipt.
    pub fn abort_if_running(&self, bot_id: &str, call_id: &str) -> Result<bool, CoreError> {
        let key = receipt_key(bot_id, call_id);
        let mut guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.receipts.get(&key)
            && rec.state == ActionReceiptState::Running
        {
            guard.receipts.remove(&key);
            persist_store_atomic(&self.path, &guard)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn get(&self, bot_id: &str, call_id: &str) -> Option<NativeActionReceipt> {
        let key = receipt_key(bot_id, call_id);
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .receipts
            .get(&key)
            .cloned()
    }
}

fn receipt_key(bot_id: &str, call_id: &str) -> String {
    format!("{bot_id}::{call_id}")
}

fn canonical_json_sha256(val: &Value) -> String {
    let canonical = canonicalize_value(val);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    sha256_hex(&bytes)
}

fn canonicalize_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, val) in map {
                sorted.insert(k.clone(), canonicalize_value(val));
            }
            let mut out = serde_json::Map::new();
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_value).collect()),
        other => other.clone(),
    }
}

fn prune_oldest(map: &mut BTreeMap<String, NativeActionReceipt>) {
    if map.len() <= MAX_STORED_RECEIPTS {
        return;
    }
    let mut keys_by_time: Vec<(DateTime<Utc>, String)> =
        map.iter().map(|(k, v)| (v.updated_at, k.clone())).collect();
    keys_by_time.sort_by_key(|(ts, _)| *ts);
    let to_remove = map.len().saturating_sub(MAX_STORED_RECEIPTS);
    for (_, k) in keys_by_time.into_iter().take(to_remove) {
        map.remove(&k);
    }
}

fn persist_store_atomic(dest: &Path, store: &ReceiptDiskStore) -> Result<(), CoreError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            CoreError::unavailable("receipt_store_io", format!("Create dir failed: {e}"))
        })?;
    }
    let tmp_path = dest.with_extension(format!("tmp.{}", Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path).map_err(|e| {
        CoreError::unavailable("receipt_store_io", format!("Create temp file failed: {e}"))
    })?;
    let serialized = serde_json::to_vec_pretty(store).map_err(|e| {
        CoreError::unavailable(
            "receipt_store_io",
            format!("Serialize receipts failed: {e}"),
        )
    })?;
    if let Err(e) = file.write_all(&serialized).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::unavailable(
            "receipt_store_io",
            format!("Write temp receipts failed: {e}"),
        ));
    }
    drop(file);
    fs::rename(&tmp_path, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        CoreError::unavailable("receipt_store_io", format!("Rename receipts failed: {e}"))
    })
}
