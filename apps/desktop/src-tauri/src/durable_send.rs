use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

/// Maximum single durable journal snapshot size (4 MiB per Spec 012 §3.2.4).
pub const DURABLE_SEND_JOURNAL_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Maximum single staged attachment size (200 MiB per Spec 012 §3.3.3).
pub const DURABLE_STAGING_FILE_MAX_BYTES: usize = 200 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DurableSendSlotEnvelope {
    pub generation: u64,
    pub scope: String,
    pub journal: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StagedFileMeta {
    pub staging_id: String,
    pub byte_size: u64,
    pub sha256: String,
}

pub struct DurableSendStore {
    journal_dir: PathBuf,
    staging_root: PathBuf,
    scope_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl DurableSendStore {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            journal_dir: base_dir.join("durable-send"),
            staging_root: base_dir.join("durable-staging"),
            scope_locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn from_app(app: &AppHandle) -> Self {
        let base_dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        Self::new(base_dir)
    }

    fn lock_for_scope(&self, scope_hash: &str) -> DesktopResult<Arc<Mutex<()>>> {
        let mut guard = self
            .scope_locks
            .lock()
            .map_err(|_| DesktopError::storage("DurableSend scope lock map poisoned"))?;
        Ok(guard
            .entry(scope_hash.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone())
    }

    fn validate_scope(scope: &str) -> DesktopResult<&str> {
        let trimmed = scope.trim();
        if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(|c| c.is_control()) {
            return Err(DesktopError::invalid_input(
                "Invalid durable send account scope",
            ));
        }
        Ok(trimmed)
    }

    pub fn scope_hash(scope: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(scope.as_bytes());
        hex::encode(hasher.finalize())
    }

    fn validate_uuid(raw: &str) -> DesktopResult<&str> {
        let s = raw.trim();
        let bytes = s.as_bytes();
        // Canonical 36-char UUID (8-4-4-4-12 hex) prevents path traversal
        if bytes.len() != 36 {
            return Err(DesktopError::invalid_input(
                "stagingId must be a valid canonical UUID",
            ));
        }
        for (idx, &b) in bytes.iter().enumerate() {
            if matches!(idx, 8 | 13 | 18 | 23) {
                if b != b'-' {
                    return Err(DesktopError::invalid_input(
                        "stagingId must be a valid canonical UUID",
                    ));
                }
            } else if !b.is_ascii_hexdigit() {
                return Err(DesktopError::invalid_input(
                    "stagingId must be a valid canonical UUID",
                ));
            }
        }
        Ok(s)
    }

    fn scope_staging_dir(&self, scope_hash: &str) -> PathBuf {
        self.staging_root.join(scope_hash)
    }

    fn slot_paths(&self, scope_hash: &str) -> [PathBuf; 4] {
        [
            self.journal_dir.join(format!("{scope_hash}.a.json")),
            self.journal_dir.join(format!("{scope_hash}.a.json.next")),
            self.journal_dir.join(format!("{scope_hash}.b.json")),
            self.journal_dir.join(format!("{scope_hash}.b.json.next")),
        ]
    }

    fn read_best_envelope(&self, scope: &str, scope_hash: &str) -> Option<DurableSendSlotEnvelope> {
        let mut best: Option<DurableSendSlotEnvelope> = None;
        for candidate in self.slot_paths(scope_hash) {
            let Ok(meta) = fs::metadata(&candidate) else {
                continue;
            };
            if meta.len() as usize > DURABLE_SEND_JOURNAL_MAX_BYTES {
                continue;
            }
            let Ok(bytes) = fs::read(&candidate) else {
                continue;
            };
            let Ok(env) = serde_json::from_slice::<DurableSendSlotEnvelope>(&bytes) else {
                continue;
            };
            if env.scope != scope {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|cur| env.generation > cur.generation)
            {
                best = Some(env);
            }
        }
        best
    }

    /// Reads the highest valid generation snapshot across `.a`/`.b` (and any valid `.next`).
    pub fn read_journal(&self, scope: &str) -> DesktopResult<Option<Value>> {
        let valid_scope = Self::validate_scope(scope)?;
        let hash = Self::scope_hash(valid_scope);
        let scope_lock = self.lock_for_scope(&hash)?;
        let _guard = scope_lock
            .lock()
            .map_err(|_| DesktopError::storage("DurableSend scope mutex poisoned"))?;

        Ok(self
            .read_best_envelope(valid_scope, &hash)
            .map(|e| e.journal))
    }

    /// Atomically rotates between `.a.json` and `.b.json` using monotonic `generation`,
    /// `0600` temp `.next` write + `file.sync_all()` + atomic `rename` + parent dir `sync_all()`.
    pub fn write_journal(&self, scope: &str, journal: Value) -> DesktopResult<u64> {
        let valid_scope = Self::validate_scope(scope)?;
        let hash = Self::scope_hash(valid_scope);
        let scope_lock = self.lock_for_scope(&hash)?;
        let _guard = scope_lock
            .lock()
            .map_err(|_| DesktopError::storage("DurableSend scope mutex poisoned"))?;

        fs::create_dir_all(&self.journal_dir).map_err(|e| {
            DesktopError::storage(format!("Failed to create durable-send dir: {e}"))
        })?;

        let prev_gen = self
            .read_best_envelope(valid_scope, &hash)
            .map(|e| e.generation)
            .unwrap_or(0);
        let next_gen = prev_gen.saturating_add(1);

        let envelope = DurableSendSlotEnvelope {
            generation: next_gen,
            scope: valid_scope.to_string(),
            journal,
        };
        let encoded = serde_json::to_vec(&envelope)
            .map_err(|e| DesktopError::storage(format!("Failed to serialize journal: {e}")))?;
        if encoded.len() > DURABLE_SEND_JOURNAL_MAX_BYTES {
            return Err(DesktopError::invalid_input(format!(
                "Durable journal exceeds maximum size of {} bytes",
                DURABLE_SEND_JOURNAL_MAX_BYTES
            )));
        }

        let slot = if next_gen % 2 == 1 { "a" } else { "b" };
        let final_path = self.journal_dir.join(format!("{hash}.{slot}.json"));
        let next_path = self.journal_dir.join(format!("{hash}.{slot}.json.next"));

        write_atomic_0600(&next_path, &final_path, &encoded)?;
        Ok(next_gen)
    }

    /// Stages attachment bytes under `<appData>/durable-staging/<scopeHash>/<uuid>.bin`
    /// with strict per-scope isolation (`0600`, fsynced).
    pub fn stage_file(
        &self,
        scope: &str,
        staging_id: &str,
        bytes: &[u8],
    ) -> DesktopResult<StagedFileMeta> {
        self.stage_file_with_limit(scope, staging_id, bytes, DURABLE_STAGING_FILE_MAX_BYTES)
    }

    pub fn stage_file_with_limit(
        &self,
        scope: &str,
        staging_id: &str,
        bytes: &[u8],
        max_bytes: usize,
    ) -> DesktopResult<StagedFileMeta> {
        let valid_scope = Self::validate_scope(scope)?;
        let uuid = Self::validate_uuid(staging_id)?;
        if bytes.len() > max_bytes {
            return Err(DesktopError::invalid_input(format!(
                "Staged attachment exceeds {} bytes limit",
                max_bytes
            )));
        }

        let hash = Self::scope_hash(valid_scope);
        let scope_lock = self.lock_for_scope(&hash)?;
        let _guard = scope_lock
            .lock()
            .map_err(|_| DesktopError::storage("DurableSend scope mutex poisoned"))?;

        let dir = self.scope_staging_dir(&hash);
        fs::create_dir_all(&dir)
            .map_err(|e| DesktopError::storage(format!("Failed to create staging dir: {e}")))?;

        let final_path = dir.join(format!("{uuid}.bin"));
        let tmp_path = dir.join(format!("{uuid}.bin.next"));

        write_atomic_0600(&tmp_path, &final_path, bytes)?;

        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let sha256 = hex::encode(hasher.finalize());

        Ok(StagedFileMeta {
            staging_id: uuid.to_string(),
            byte_size: bytes.len() as u64,
            sha256,
        })
    }

    pub fn read_staged(&self, scope: &str, staging_id: &str) -> DesktopResult<Vec<u8>> {
        let valid_scope = Self::validate_scope(scope)?;
        let uuid = Self::validate_uuid(staging_id)?;
        let hash = Self::scope_hash(valid_scope);
        let path = self.scope_staging_dir(&hash).join(format!("{uuid}.bin"));
        let meta = fs::metadata(&path)
            .map_err(|e| DesktopError::storage(format!("Staged file not found: {e}")))?;
        if meta.len() as usize > DURABLE_STAGING_FILE_MAX_BYTES {
            return Err(DesktopError::invalid_input(
                "Staged file exceeds maximum allowed size",
            ));
        }
        fs::read(&path)
            .map_err(|e| DesktopError::storage(format!("Failed to read staged file: {e}")))
    }

    pub fn discard_staged(&self, scope: &str, staging_id: &str) -> DesktopResult<()> {
        let valid_scope = Self::validate_scope(scope)?;
        let uuid = Self::validate_uuid(staging_id)?;
        let hash = Self::scope_hash(valid_scope);
        let dir = self.scope_staging_dir(&hash);
        let _ = fs::remove_file(dir.join(format!("{uuid}.bin")));
        let _ = fs::remove_file(dir.join(format!("{uuid}.bin.next")));
        Ok(())
    }

    /// Removes unreferenced `.bin` / `.bin.next` files strictly inside the given account's
    /// `<scopeHash>` staging directory so other accounts' queued attachments are never touched.
    pub fn prune_orphans(&self, scope: &str, keep_ids: &[String]) -> DesktopResult<usize> {
        let valid_scope = Self::validate_scope(scope)?;
        let hash = Self::scope_hash(valid_scope);
        let scope_lock = self.lock_for_scope(&hash)?;
        let _guard = scope_lock
            .lock()
            .map_err(|_| DesktopError::storage("DurableSend scope mutex poisoned"))?;

        let dir = self.scope_staging_dir(&hash);
        if !dir.exists() {
            return Ok(0);
        }
        let keep_set: HashSet<&str> = keep_ids.iter().map(String::as_str).collect();
        let mut removed = 0usize;

        let entries = fs::read_dir(&dir)
            .map_err(|e| DesktopError::storage(format!("Failed to list staging dir: {e}")))?;

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(stem) = name.strip_suffix(".bin") {
                if !keep_set.contains(stem) && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            } else if name.ends_with(".bin.next") && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

fn write_atomic_0600(tmp_path: &Path, final_path: &Path, data: &[u8]) -> DesktopResult<()> {
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(tmp_path)
            .map_err(|e| DesktopError::storage(format!("Failed to open temp file: {e}")))?;
        file.write_all(data)
            .map_err(|e| DesktopError::storage(format!("Failed to write temp file: {e}")))?;
        file.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync temp file: {e}")))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(tmp_path, fs::Permissions::from_mode(0o600));
    }

    fs::rename(tmp_path, final_path)
        .map_err(|e| DesktopError::storage(format!("Failed to atomically commit file: {e}")))?;

    if let Some(parent) = final_path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

#[tauri::command]
pub fn durable_send_read(
    window: WebviewWindow,
    store: State<'_, DurableSendStore>,
    scope: String,
) -> DesktopResult<Option<Value>> {
    ensure_main_window(&window, "durable_send_read")?;
    store.read_journal(&scope)
}

#[tauri::command]
pub fn durable_send_write(
    window: WebviewWindow,
    store: State<'_, DurableSendStore>,
    scope: String,
    journal: Value,
) -> DesktopResult<u64> {
    ensure_main_window(&window, "durable_send_write")?;
    store.write_journal(&scope, journal)
}

fn decode_percent_utf8(raw: &str) -> DesktopResult<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex_slice = &raw[i + 1..i + 3];
            if let Ok(val) = u8::from_str_radix(hex_slice, 16) {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
        .map_err(|_| DesktopError::invalid_input("Invalid UTF-8 percent-encoded x-scope header"))
}

/// Accepts raw binary attachment bytes via Tauri v2 `tauri::ipc::Request`
/// (zero JSON array serialization overhead), with percent-encoded `x-scope` and `x-staging-id` headers.
#[tauri::command]
pub fn durable_send_stage_file(
    window: WebviewWindow,
    store: State<'_, DurableSendStore>,
    req: Request<'_>,
) -> DesktopResult<StagedFileMeta> {
    ensure_main_window(&window, "durable_send_stage_file")?;
    let raw_scope = req
        .headers()
        .get("x-scope")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| DesktopError::invalid_input("Missing x-scope header"))?;
    let scope = decode_percent_utf8(raw_scope)?;
    let staging_id = req
        .headers()
        .get("x-staging-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| DesktopError::invalid_input("Missing x-staging-id header"))?;

    let InvokeBody::Raw(bytes) = req.body() else {
        return Err(DesktopError::invalid_input(
            "Expected raw binary payload for durable_send_stage_file",
        ));
    };

    store.stage_file(&scope, staging_id, bytes)
}

/// Returns raw binary staged attachment bytes via Tauri v2 `tauri::ipc::Response`
/// (delivered directly as `ArrayBuffer` to JS with zero JSON overhead).
#[tauri::command]
pub fn durable_send_read_staged(
    window: WebviewWindow,
    store: State<'_, DurableSendStore>,
    scope: String,
    staging_id: String,
) -> DesktopResult<Response> {
    ensure_main_window(&window, "durable_send_read_staged")?;
    let bytes = store.read_staged(&scope, &staging_id)?;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub fn durable_send_discard_staged(
    window: WebviewWindow,
    store: State<'_, DurableSendStore>,
    scope: String,
    staging_id: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "durable_send_discard_staged")?;
    store.discard_staged(&scope, &staging_id)
}

#[tauri::command]
pub fn durable_send_prune_orphans(
    window: WebviewWindow,
    store: State<'_, DurableSendStore>,
    scope: String,
    keep_ids: Vec<String>,
) -> DesktopResult<usize> {
    ensure_main_window(&window, "durable_send_prune_orphans")?;
    store.prune_orphans(&scope, &keep_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::thread;
    use tempfile::tempdir;

    const VALID_UUID_1: &str = "550e8400-e29b-41d4-a716-446655440001";
    const VALID_UUID_2: &str = "550e8400-e29b-41d4-a716-446655440002";
    const VALID_UUID_3: &str = "550e8400-e29b-41d4-a716-446655440003";

    #[test]
    fn rotates_ab_slots_recovers_valid_higher_next_and_falls_back_on_corruption() {
        let dir = tempdir().unwrap();
        let store = DurableSendStore::new(dir.path().to_path_buf());
        let scope = "personal|http://127.0.0.1:8787|personal|u1";

        let g1 = store
            .write_journal(scope, json!({ "items": [{ "nonce": "n1" }] }))
            .unwrap();
        assert_eq!(g1, 1);

        let g2 = store
            .write_journal(
                scope,
                json!({ "items": [{ "nonce": "n1" }, { "nonce": "n2" }] }),
            )
            .unwrap();
        assert_eq!(g2, 2);

        let hash = DurableSendStore::scope_hash(scope);
        let slot_a = dir
            .path()
            .join("durable-send")
            .join(format!("{hash}.a.json"));

        // Verify 0600 file permissions on Unix
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&slot_a).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Case 1: Valid higher-generation `.next` file must be recovered
        let valid_next = dir
            .path()
            .join("durable-send")
            .join(format!("{hash}.a.json.next"));
        let env3 = DurableSendSlotEnvelope {
            generation: 3,
            scope: scope.to_string(),
            journal: json!({ "items": [{ "nonce": "n1" }, { "nonce": "n2" }, { "nonce": "n3" }] }),
        };
        fs::write(&valid_next, serde_json::to_vec(&env3).unwrap()).unwrap();
        let recovered_next = store.read_journal(scope).unwrap().unwrap();
        assert_eq!(recovered_next["items"].as_array().unwrap().len(), 3);

        // Case 2: Corrupted `.next` skipped -> returns gen 2 from `.b.json`
        fs::write(&valid_next, b"{ truncated crash payload").unwrap();
        let loaded = store.read_journal(scope).unwrap().unwrap();
        assert_eq!(loaded["items"].as_array().unwrap().len(), 2);

        // Case 3: Corrupt `.b.json` as well -> falls back to gen 1 in `.a.json`
        let slot_b = dir
            .path()
            .join("durable-send")
            .join(format!("{hash}.b.json"));
        fs::write(&slot_b, b"corrupt!").unwrap();

        let fallback = store.read_journal(scope).unwrap().unwrap();
        assert_eq!(fallback["items"].as_array().unwrap().len(), 1);
        assert_eq!(fallback["items"][0]["nonce"], "n1");
    }

    #[test]
    fn rejects_oversized_journal_oversized_attachment_and_path_traversal() {
        let dir = tempdir().unwrap();
        let store = DurableSendStore::new(dir.path().to_path_buf());
        let scope = "enterprise|https://hub.example.com|ent-1|u2";

        // > 4 MiB journal rejected
        let huge = "x".repeat(DURABLE_SEND_JOURNAL_MAX_BYTES + 1024);
        assert_eq!(
            store
                .write_journal(scope, json!({ "blob": huge }))
                .unwrap_err()
                .code,
            "INVALID_INPUT"
        );

        // Attachment exceeding configured limit rejected (tests exact size guard used for 200 MiB)
        assert_eq!(
            store
                .stage_file_with_limit(scope, VALID_UUID_1, &[0u8; 32], 16)
                .unwrap_err()
                .code,
            "INVALID_INPUT"
        );

        // Non-UUID / traversal stagingId rejected
        assert_eq!(
            store
                .stage_file(scope, "../escape", b"abc")
                .unwrap_err()
                .code,
            "INVALID_INPUT"
        );
        assert_eq!(
            store.read_staged(scope, "not-a-uuid").unwrap_err().code,
            "INVALID_INPUT"
        );
    }

    #[test]
    fn isolates_staging_and_orphan_pruning_per_account_scope() {
        let dir = tempdir().unwrap();
        let store = DurableSendStore::new(dir.path().to_path_buf());
        let scope_a = "personal|http://127.0.0.1:8787|personal|alice";
        let scope_b = "enterprise|https://hub.example.com|ent-1|bob";

        let meta_a1 = store
            .stage_file(scope_a, VALID_UUID_1, b"alice-keep")
            .unwrap();
        assert_eq!(meta_a1.byte_size, 10);
        store
            .stage_file(scope_a, VALID_UUID_2, b"alice-orphan")
            .unwrap();
        store
            .stage_file(scope_b, VALID_UUID_3, b"bob-queued")
            .unwrap();

        // Pruning scope_a must remove only VALID_UUID_2 and NEVER touch scope_b's VALID_UUID_3
        let pruned = store
            .prune_orphans(scope_a, &[VALID_UUID_1.to_string()])
            .unwrap();
        assert_eq!(pruned, 1);
        assert!(store.read_staged(scope_a, VALID_UUID_2).is_err());
        assert_eq!(
            store.read_staged(scope_a, VALID_UUID_1).unwrap(),
            b"alice-keep"
        );
        assert_eq!(
            store.read_staged(scope_b, VALID_UUID_3).unwrap(),
            b"bob-queued"
        );

        // Even pruning scope_a with an empty keep list leaves scope_b intact
        let pruned_all_a = store.prune_orphans(scope_a, &[]).unwrap();
        assert_eq!(pruned_all_a, 1);
        assert_eq!(
            store.read_staged(scope_b, VALID_UUID_3).unwrap(),
            b"bob-queued"
        );
    }

    #[test]
    fn serializes_concurrent_writes_to_same_scope_monotonically() {
        let dir = tempdir().unwrap();
        let store = Arc::new(DurableSendStore::new(dir.path().to_path_buf()));
        let scope = "personal|http://127.0.0.1:8787|personal|concurrent";

        let mut handles = Vec::new();
        for i in 0..8u64 {
            let s = Arc::clone(&store);
            handles.push(thread::spawn(move || {
                s.write_journal(scope, json!({ "step": i })).unwrap()
            }));
        }

        let mut gens: Vec<u64> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        gens.sort();
        assert_eq!(gens, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(store.read_journal(scope).unwrap().is_some());
    }

    #[test]
    fn decodes_percent_encoded_utf8_scope_header_safely() {
        let encoded = "enterprise%7Chttps%3A%2F%2Fhub.xinghe.demo%7C%E5%91%A8%E6%98%8E%E8%BF%9C";
        let decoded = decode_percent_utf8(encoded).unwrap();
        assert_eq!(decoded, "enterprise|https://hub.xinghe.demo|周明远");

        // Reject invalid UTF-8 byte sequence
        assert!(decode_percent_utf8("%FF%FE").is_err());
    }
}
