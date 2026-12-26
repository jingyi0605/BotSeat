use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Manager, State, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

/// Maximum serialized draft map size per account scope (2 MiB).
pub const CHAT_DRAFTS_MAX_BYTES: usize = 2 * 1024 * 1024;
/// Maximum single draft attachment binary size (200 MiB, matching durable staging limit).
pub const CHAT_DRAFT_ATTACHMENT_MAX_BYTES: usize = 200 * 1024 * 1024;

pub struct ChatDraftsStore {
    root_dir: PathBuf,
    attachments_root: PathBuf,
    scope_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl ChatDraftsStore {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            root_dir: base_dir.join("chat-drafts"),
            attachments_root: base_dir.join("chat-draft-attachments"),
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

    fn validate_scope(scope: &str) -> DesktopResult<&str> {
        let trimmed = scope.trim();
        if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(|c| c.is_control()) {
            return Err(DesktopError::invalid_input("Invalid chat drafts scope"));
        }
        Ok(trimmed)
    }

    fn validate_attachment_id(raw: &str) -> DesktopResult<&str> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(DesktopError::invalid_input(
                "Invalid chat draft attachment id",
            ));
        }
        Ok(trimmed)
    }

    pub fn scope_hash(scope: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(scope.as_bytes());
        hex::encode(hasher.finalize())
    }

    fn lock_for_scope(&self, scope_hash: &str) -> DesktopResult<Arc<Mutex<()>>> {
        let mut guard = self
            .scope_locks
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock map poisoned"))?;
        Ok(guard
            .entry(scope_hash.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone())
    }

    fn file_path(&self, scope_hash: &str) -> PathBuf {
        self.root_dir.join(format!("{scope_hash}.json"))
    }

    fn scope_attachments_dir(&self, scope_hash: &str) -> PathBuf {
        self.attachments_root.join(scope_hash)
    }

    fn attachment_path(&self, scope_hash: &str, attachment_id: &str) -> PathBuf {
        self.scope_attachments_dir(scope_hash)
            .join(format!("{attachment_id}.bin"))
    }

    pub fn read(&self, scope: &str) -> DesktopResult<Option<Value>> {
        let validated = Self::validate_scope(scope)?;
        let hash = Self::scope_hash(validated);
        let lock = self.lock_for_scope(&hash)?;
        let _guard = lock
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock poisoned"))?;

        let path = self.file_path(&hash);
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path)
            .map_err(|e| DesktopError::storage(format!("Failed to read chat drafts: {e}")))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|e| DesktopError::storage(format!("Failed to parse chat drafts: {e}")))?;
        if !parsed.is_object() {
            return Ok(None);
        }
        Ok(Some(parsed))
    }

    pub fn write(&self, scope: &str, drafts: Value) -> DesktopResult<()> {
        let validated = Self::validate_scope(scope)?;
        if !drafts.is_object() {
            return Err(DesktopError::invalid_input(
                "Chat drafts payload must be a JSON object",
            ));
        }

        let hash = Self::scope_hash(validated);
        let lock = self.lock_for_scope(&hash)?;
        let _guard = lock
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock poisoned"))?;

        let path = self.file_path(&hash);
        if drafts.as_object().is_some_and(|map| map.is_empty()) {
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            return Ok(());
        }

        let serialized = serde_json::to_vec(&drafts)
            .map_err(|e| DesktopError::storage(format!("Failed to serialize chat drafts: {e}")))?;
        if serialized.len() > CHAT_DRAFTS_MAX_BYTES {
            return Err(DesktopError::invalid_input(
                "Chat drafts payload exceeds maximum allowed size",
            ));
        }

        fs::create_dir_all(&self.root_dir)
            .map_err(|e| DesktopError::storage(format!("Failed to create chat-drafts dir: {e}")))?;

        write_atomic(&path, &serialized, "json.tmp")
    }

    pub fn write_attachment(
        &self,
        scope: &str,
        attachment_id: &str,
        bytes: &[u8],
    ) -> DesktopResult<()> {
        let validated = Self::validate_scope(scope)?;
        let att_id = Self::validate_attachment_id(attachment_id)?;
        if bytes.len() > CHAT_DRAFT_ATTACHMENT_MAX_BYTES {
            return Err(DesktopError::invalid_input(
                "Chat draft attachment exceeds maximum allowed size",
            ));
        }
        let hash = Self::scope_hash(validated);
        let lock = self.lock_for_scope(&hash)?;
        let _guard = lock
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock poisoned"))?;

        let dir = self.scope_attachments_dir(&hash);
        fs::create_dir_all(&dir).map_err(|e| {
            DesktopError::storage(format!("Failed to create chat-draft-attachments dir: {e}"))
        })?;
        let path = self.attachment_path(&hash, att_id);
        write_atomic(&path, bytes, "bin.tmp")
    }

    pub fn read_attachment(&self, scope: &str, attachment_id: &str) -> DesktopResult<Vec<u8>> {
        let validated = Self::validate_scope(scope)?;
        let att_id = Self::validate_attachment_id(attachment_id)?;
        let hash = Self::scope_hash(validated);
        let lock = self.lock_for_scope(&hash)?;
        let _guard = lock
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock poisoned"))?;

        let path = self.attachment_path(&hash, att_id);
        fs::read(&path).map_err(|e| {
            DesktopError::storage(format!("Failed to read chat draft attachment: {e}"))
        })
    }

    pub fn delete_attachment(&self, scope: &str, attachment_id: &str) -> DesktopResult<()> {
        let validated = Self::validate_scope(scope)?;
        let att_id = Self::validate_attachment_id(attachment_id)?;
        let hash = Self::scope_hash(validated);
        let lock = self.lock_for_scope(&hash)?;
        let _guard = lock
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock poisoned"))?;

        let path = self.attachment_path(&hash, att_id);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        Ok(())
    }

    pub fn prune_attachments(&self, scope: &str, keep_ids: &[String]) -> DesktopResult<usize> {
        let validated = Self::validate_scope(scope)?;
        let hash = Self::scope_hash(validated);
        let lock = self.lock_for_scope(&hash)?;
        let _guard = lock
            .lock()
            .map_err(|_| DesktopError::storage("ChatDrafts scope lock poisoned"))?;

        let dir = self.scope_attachments_dir(&hash);
        if !dir.exists() {
            return Ok(0);
        }
        let keep: HashSet<&str> = keep_ids.iter().map(String::as_str).collect();
        let mut removed = 0usize;
        let entries = fs::read_dir(&dir).map_err(|e| {
            DesktopError::storage(format!("Failed to list chat draft attachments: {e}"))
        })?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".bin") else {
                continue;
            };
            if !keep.contains(stem) && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

fn write_atomic(path: &Path, bytes: &[u8], tmp_ext: &str) -> DesktopResult<()> {
    let tmp_path = path.with_extension(tmp_ext);
    let mut file = File::create(&tmp_path)
        .map_err(|e| DesktopError::storage(format!("Failed to create temp drafts file: {e}")))?;
    file.write_all(bytes)
        .map_err(|e| DesktopError::storage(format!("Failed to write temp drafts file: {e}")))?;
    file.sync_all()
        .map_err(|e| DesktopError::storage(format!("Failed to flush temp drafts file: {e}")))?;
    drop(file);
    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path)
        .map_err(|e| DesktopError::storage(format!("Failed to replace drafts file: {e}")))?;
    Ok(())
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

#[tauri::command]
pub fn chat_drafts_read(
    window: WebviewWindow,
    store: State<'_, ChatDraftsStore>,
    scope: String,
) -> DesktopResult<Option<Value>> {
    ensure_main_window(&window, "chat_drafts_read")?;
    store.read(&scope)
}

#[tauri::command]
pub fn chat_drafts_write(
    window: WebviewWindow,
    store: State<'_, ChatDraftsStore>,
    scope: String,
    drafts: Value,
) -> DesktopResult<()> {
    ensure_main_window(&window, "chat_drafts_write")?;
    store.write(&scope, drafts)
}

#[tauri::command]
pub fn chat_draft_attachment_write(
    window: WebviewWindow,
    store: State<'_, ChatDraftsStore>,
    req: Request<'_>,
) -> DesktopResult<()> {
    ensure_main_window(&window, "chat_draft_attachment_write")?;
    let raw_scope = req
        .headers()
        .get("x-scope")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| DesktopError::invalid_input("Missing x-scope header"))?;
    let scope = decode_percent_utf8(raw_scope)?;
    let attachment_id = req
        .headers()
        .get("x-attachment-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| DesktopError::invalid_input("Missing x-attachment-id header"))?;
    let InvokeBody::Raw(bytes) = req.body() else {
        return Err(DesktopError::invalid_input(
            "Expected raw binary payload for chat_draft_attachment_write",
        ));
    };
    store.write_attachment(&scope, attachment_id, bytes)
}

#[tauri::command]
pub fn chat_draft_attachment_read(
    window: WebviewWindow,
    store: State<'_, ChatDraftsStore>,
    scope: String,
    attachment_id: String,
) -> DesktopResult<Response> {
    ensure_main_window(&window, "chat_draft_attachment_read")?;
    let bytes = store.read_attachment(&scope, &attachment_id)?;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub fn chat_draft_attachment_delete(
    window: WebviewWindow,
    store: State<'_, ChatDraftsStore>,
    scope: String,
    attachment_id: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "chat_draft_attachment_delete")?;
    store.delete_attachment(&scope, &attachment_id)
}

#[tauri::command]
pub fn chat_draft_attachment_prune(
    window: WebviewWindow,
    store: State<'_, ChatDraftsStore>,
    scope: String,
    keep_ids: Vec<String>,
) -> DesktopResult<usize> {
    ensure_main_window(&window, "chat_draft_attachment_prune")?;
    store.prune_attachments(&scope, &keep_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn isolates_and_persists_drafts_by_scope() {
        let dir =
            std::env::temp_dir().join(format!("botseat-chat-drafts-{}", uuid::Uuid::new_v4()));
        let store = ChatDraftsStore::new(dir.clone());

        assert_eq!(
            store
                .read("personal|http://127.0.0.1:8787|personal|u1")
                .unwrap(),
            None
        );

        let scope_a = "personal|http://127.0.0.1:8787|personal|u1";
        let scope_b = "enterprise|https://hub.example.com|ent-1|u1";

        store
            .write(
                scope_a,
                json!({
                    "bot:atlas": { "text": "Draft for Atlas", "updatedAt": 100 },
                    "bot:nova": { "text": "Draft for Nova", "updatedAt": 200 }
                }),
            )
            .unwrap();
        store
            .write(
                scope_b,
                json!({
                    "bot:atlas": { "text": "Enterprise Atlas draft", "updatedAt": 300 }
                }),
            )
            .unwrap();

        // Reload with a fresh store instance simulating app exit & restart.
        let reloaded = ChatDraftsStore::new(dir.clone());
        let read_a = reloaded.read(scope_a).unwrap().unwrap();
        let read_b = reloaded.read(scope_b).unwrap().unwrap();
        assert_eq!(read_a["bot:atlas"]["text"], "Draft for Atlas");
        assert_eq!(read_a["bot:nova"]["text"], "Draft for Nova");
        assert_eq!(read_b["bot:atlas"]["text"], "Enterprise Atlas draft");

        // Writing an empty object deletes the backing file cleanly.
        reloaded.write(scope_a, json!({})).unwrap();
        assert_eq!(reloaded.read(scope_a).unwrap(), None);
        assert!(reloaded.read(scope_b).unwrap().is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_isolates_and_prunes_draft_attachments() {
        let dir =
            std::env::temp_dir().join(format!("botseat-chat-draft-att-{}", uuid::Uuid::new_v4()));
        let store = ChatDraftsStore::new(dir.clone());
        let scope_a = "personal|http://127.0.0.1:8787|personal|u1";
        let scope_b = "enterprise|https://hub.example.com|ent-1|u1";

        store
            .write_attachment(scope_a, "att-1", b"png-bytes-a1")
            .unwrap();
        store
            .write_attachment(scope_a, "att-2", b"pdf-bytes-a2")
            .unwrap();
        store
            .write_attachment(scope_b, "att-1", b"enterprise-bytes-b1")
            .unwrap();

        let reloaded = ChatDraftsStore::new(dir.clone());
        assert_eq!(
            reloaded.read_attachment(scope_a, "att-1").unwrap(),
            b"png-bytes-a1"
        );
        assert_eq!(
            reloaded.read_attachment(scope_b, "att-1").unwrap(),
            b"enterprise-bytes-b1"
        );

        let pruned = reloaded
            .prune_attachments(scope_a, &["att-1".to_string()])
            .unwrap();
        assert_eq!(pruned, 1);
        assert!(reloaded.read_attachment(scope_a, "att-2").is_err());
        assert_eq!(
            reloaded.read_attachment(scope_a, "att-1").unwrap(),
            b"png-bytes-a1"
        );
        assert_eq!(
            reloaded.read_attachment(scope_b, "att-1").unwrap(),
            b"enterprise-bytes-b1"
        );

        reloaded.delete_attachment(scope_a, "att-1").unwrap();
        assert!(reloaded.read_attachment(scope_a, "att-1").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
