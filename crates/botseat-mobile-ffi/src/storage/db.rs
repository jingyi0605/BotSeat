//! Encrypted SQLite databases for global space metadata and per-partition isolated projections
//! (`design.md` §4.1).

use std::path::{Path, PathBuf};

use botseat_core::ids::sha256_hex;
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::MobileError;
use crate::storage::crypto::PartitionCipher;
use crate::types::{DraftPayload, MobileSpaceSession, OutboxMessageEntry, OutboxStatus};

/// 512 MiB per-partition attachment LRU cache cap (`design.md` §4.1).
pub const ATTACHMENT_CACHE_LIMIT_BYTES: i64 = 512 * 1024 * 1024;

fn map_sql_err(err: rusqlite::Error) -> MobileError {
    MobileError::storage(
        "sqlite_error",
        "本地加密数据库读写失败。",
        format!("SQLite error: {err}"),
    )
    .with_diagnostic(err.to_string())
}

fn open_connection(path: &Path) -> Result<Connection, MobileError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            MobileError::storage(
                "storage_dir_create_failed",
                "创建本地存储目录失败。",
                format!("Failed creating storage directory: {e}"),
            )
        })?;
    }
    let conn = Connection::open(path).map_err(map_sql_err)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(map_sql_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(map_sql_err)?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(map_sql_err)?;
    Ok(conn)
}

/// Global (device-level) encrypted index database at `<data_dir>/meta.db`.
pub struct MetaDb {
    conn: Connection,
    cipher: PartitionCipher,
}

impl MetaDb {
    pub fn open(data_dir: &Path, master_key: &[u8]) -> Result<Self, MobileError> {
        let path = data_dir.join("meta.db");
        let conn = open_connection(&path)?;
        let cipher = PartitionCipher::derive(master_key, "__meta__")?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS saved_spaces (
                partition_key TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS meta_kv (
                key           TEXT PRIMARY KEY NOT NULL,
                value_enc     BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS migration_markers (
                marker        TEXT PRIMARY KEY NOT NULL,
                completed_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS migration_checkpoints (
                source        TEXT NOT NULL,
                partition_key TEXT NOT NULL,
                done_at_ms    INTEGER NOT NULL,
                PRIMARY KEY (source, partition_key)
            );
            CREATE TABLE IF NOT EXISTS migration_unmatched (
                source        TEXT NOT NULL,
                legacy_key    TEXT NOT NULL,
                payload_enc   BLOB NOT NULL,
                stored_at_ms  INTEGER NOT NULL,
                PRIMARY KEY (source, legacy_key)
            );
            "#,
        )
        .map_err(map_sql_err)?;
        Ok(Self { conn, cipher })
    }

    pub fn upsert_saved_space(&self, session: &MobileSpaceSession) -> Result<(), MobileError> {
        let json = serde_json::to_vec(session).map_err(|e| {
            MobileError::storage("serialize_error", "序列化空间信息失败。", e.to_string())
        })?;
        let aad = format!("saved_spaces:{}", session.space_partition_key);
        let enc = self.cipher.encrypt(aad.as_bytes(), &json)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO saved_spaces (partition_key, payload_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(partition_key) DO UPDATE SET payload_enc = excluded.payload_enc, updated_at_ms = excluded.updated_at_ms",
                params![session.space_partition_key, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn get_saved_space(
        &self,
        partition_key: &str,
    ) -> Result<Option<MobileSpaceSession>, MobileError> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_enc FROM saved_spaces WHERE partition_key = ?1",
                params![partition_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(enc) = row else {
            return Ok(None);
        };
        let aad = format!("saved_spaces:{partition_key}");
        let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
        let session: MobileSpaceSession = serde_json::from_slice(&pt).map_err(|e| {
            MobileError::storage("deserialize_error", "解析空间信息失败。", e.to_string())
        })?;
        Ok(Some(session))
    }

    pub fn list_saved_spaces(&self) -> Result<Vec<MobileSpaceSession>, MobileError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT partition_key, payload_enc FROM saved_spaces ORDER BY updated_at_ms DESC",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (pk, enc) = row.map_err(map_sql_err)?;
            let aad = format!("saved_spaces:{pk}");
            let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
            let session: MobileSpaceSession = serde_json::from_slice(&pt).map_err(|e| {
                MobileError::storage("deserialize_error", "解析空间列表失败。", e.to_string())
            })?;
            out.push(session);
        }
        Ok(out)
    }

    pub fn remove_saved_space(&self, partition_key: &str) -> Result<(), MobileError> {
        self.conn
            .execute(
                "DELETE FROM saved_spaces WHERE partition_key = ?1",
                params![partition_key],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn put_meta_kv(&self, key: &str, value: &[u8]) -> Result<(), MobileError> {
        let aad = format!("meta_kv:{key}");
        let enc = self.cipher.encrypt(aad.as_bytes(), value)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO meta_kv (key, value_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_enc = excluded.value_enc, updated_at_ms = excluded.updated_at_ms",
                params![key, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn get_meta_kv(&self, key: &str) -> Result<Option<Vec<u8>>, MobileError> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT value_enc FROM meta_kv WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(enc) = row else {
            return Ok(None);
        };
        let aad = format!("meta_kv:{key}");
        Ok(Some(self.cipher.decrypt(aad.as_bytes(), &enc)?))
    }

    pub fn delete_meta_kv(&self, key: &str) -> Result<(), MobileError> {
        self.conn
            .execute("DELETE FROM meta_kv WHERE key = ?1", params![key])
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn has_migration_marker(&self, marker: &str) -> Result<bool, MobileError> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM migration_markers WHERE marker = ?1",
                params![marker],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        Ok(exists.is_some())
    }

    pub fn mark_migration_completed(&self, marker: &str) -> Result<(), MobileError> {
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO migration_markers (marker, completed_at_ms) VALUES (?1, ?2)",
                params![marker, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn has_migration_checkpoint(
        &self,
        source: &str,
        partition_key: &str,
    ) -> Result<bool, MobileError> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM migration_checkpoints WHERE source = ?1 AND partition_key = ?2",
                params![source, partition_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        Ok(exists.is_some())
    }

    pub fn mark_migration_checkpoint(
        &self,
        source: &str,
        partition_key: &str,
    ) -> Result<(), MobileError> {
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO migration_checkpoints (source, partition_key, done_at_ms) VALUES (?1, ?2, ?3)",
                params![source, partition_key, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn store_unmatched_migration(
        &self,
        source: &str,
        legacy_key: &str,
        payload_json: &[u8],
    ) -> Result<(), MobileError> {
        let aad = format!("migration_unmatched:{source}:{legacy_key}");
        let enc = self.cipher.encrypt(aad.as_bytes(), payload_json)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO migration_unmatched (source, legacy_key, payload_enc, stored_at_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                params![source, legacy_key, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_unmatched_migrations(
        &self,
        source: &str,
    ) -> Result<Vec<(String, Vec<u8>)>, MobileError> {
        let mut stmt = self
            .conn
            .prepare("SELECT legacy_key, payload_enc FROM migration_unmatched WHERE source = ?1")
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![source], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (legacy_key, enc) = row.map_err(map_sql_err)?;
            let aad = format!("migration_unmatched:{source}:{legacy_key}");
            let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
            out.push((legacy_key, pt));
        }
        Ok(out)
    }

    pub fn remove_unmatched_migration(
        &self,
        source: &str,
        legacy_key: &str,
    ) -> Result<(), MobileError> {
        self.conn
            .execute(
                "DELETE FROM migration_unmatched WHERE source = ?1 AND legacy_key = ?2",
                params![source, legacy_key],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }
}

/// Partition-isolated encrypted database at `<data_dir>/spaces/<partition_key>/projection.db`
/// and content-addressed attachment cache at `<data_dir>/spaces/<partition_key>/attachments/`.
pub struct PartitionDb {
    partition_key: String,
    db_path: PathBuf,
    attachments_dir: PathBuf,
    conn: Connection,
    cipher: PartitionCipher,
}

impl PartitionDb {
    pub fn open(
        data_dir: &Path,
        partition_key: &str,
        master_key: &[u8],
    ) -> Result<Self, MobileError> {
        let dir = data_dir.join("spaces").join(partition_key);
        let db_path = dir.join("projection.db");
        let attachments_dir = dir.join("attachments");
        std::fs::create_dir_all(&attachments_dir).map_err(|e| {
            MobileError::storage(
                "attachment_dir_create_failed",
                "创建附件缓存目录失败。",
                format!("Failed creating attachments directory: {e}"),
            )
        })?;
        let conn = open_connection(&db_path)?;
        let cipher = PartitionCipher::derive(master_key, partition_key)?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS secure_kv (
                key           TEXT PRIMARY KEY NOT NULL,
                value_enc     BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_cursors (
                scope         TEXT PRIMARY KEY NOT NULL,
                cursor        INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS drafts (
                channel_id    TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS outbox_items (
                client_id     TEXT PRIMARY KEY NOT NULL,
                channel_id    TEXT NOT NULL,
                status        TEXT NOT NULL,
                payload_enc   BLOB NOT NULL,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_outbox_channel_status
                ON outbox_items(channel_id, status, created_at_ms);
            CREATE TABLE IF NOT EXISTS attachment_cache_index (
                sha256          TEXT PRIMARY KEY NOT NULL,
                staged_id       TEXT,
                file_name       TEXT NOT NULL,
                mime_type       TEXT NOT NULL,
                byte_size       INTEGER NOT NULL,
                last_access_ms  INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_att_staged_id
                ON attachment_cache_index(staged_id);
            CREATE TABLE IF NOT EXISTS egress_consents (
                consent_key   TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS ui_preferences (
                key           TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            -- Volatile projection tables aligned with Spec 002 (cleared on snapshot.required)
            CREATE TABLE IF NOT EXISTS bots (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS channels (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS channel_messages (
                id            TEXT PRIMARY KEY NOT NULL,
                channel_id    TEXT NOT NULL,
                client_id     TEXT,
                sequence      INTEGER,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_chan_msg_chan_seq
                ON channel_messages(channel_id, sequence);
            CREATE TABLE IF NOT EXISTS outcomes (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS outcome_decisions (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS routines (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS library_entries (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS plugin_installations (
                id            TEXT PRIMARY KEY NOT NULL,
                payload_enc   BLOB NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            "#,
        )
        .map_err(map_sql_err)?;
        Ok(Self {
            partition_key: partition_key.to_owned(),
            db_path,
            attachments_dir,
            conn,
            cipher,
        })
    }

    pub fn partition_key(&self) -> &str {
        &self.partition_key
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn attachments_dir(&self) -> &Path {
        &self.attachments_dir
    }

    // ---- secure_kv (random 96-bit Nonce + AES-256-GCM per record) ----

    pub fn put_secure_kv(&self, key: &str, value: &[u8]) -> Result<(), MobileError> {
        let aad = format!("secure_kv:{}:{key}", self.partition_key);
        let enc = self.cipher.encrypt(aad.as_bytes(), value)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO secure_kv (key, value_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_enc = excluded.value_enc, updated_at_ms = excluded.updated_at_ms",
                params![key, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn get_secure_kv(&self, key: &str) -> Result<Option<Vec<u8>>, MobileError> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT value_enc FROM secure_kv WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(enc) = row else {
            return Ok(None);
        };
        let aad = format!("secure_kv:{}:{key}", self.partition_key);
        Ok(Some(self.cipher.decrypt(aad.as_bytes(), &enc)?))
    }

    pub fn delete_secure_kv(&self, key: &str) -> Result<(), MobileError> {
        self.conn
            .execute("DELETE FROM secure_kv WHERE key = ?1", params![key])
            .map_err(map_sql_err)?;
        Ok(())
    }

    // ---- sync_cursors ----

    pub fn get_cursor(&self, scope: &str) -> Result<i64, MobileError> {
        let cursor: Option<i64> = self
            .conn
            .query_row(
                "SELECT cursor FROM sync_cursors WHERE scope = ?1",
                params![scope],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        Ok(cursor.unwrap_or(0))
    }

    pub fn set_cursor(&self, scope: &str, cursor: i64) -> Result<(), MobileError> {
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO sync_cursors (scope, cursor, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(scope) DO UPDATE SET cursor = excluded.cursor, updated_at_ms = excluded.updated_at_ms",
                params![scope, cursor, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    // ---- drafts ----

    pub fn save_draft(&self, channel_id: &str, draft: &DraftPayload) -> Result<(), MobileError> {
        if draft.text.is_empty()
            && draft.attachments.is_empty()
            && draft.reply_to_message_id.is_none()
        {
            self.conn
                .execute(
                    "DELETE FROM drafts WHERE channel_id = ?1",
                    params![channel_id],
                )
                .map_err(map_sql_err)?;
            return Ok(());
        }
        let json = serde_json::to_vec(draft).map_err(|e| {
            MobileError::storage("serialize_error", "序列化草稿失败。", e.to_string())
        })?;
        let aad = format!("drafts:{}:{channel_id}", self.partition_key);
        let enc = self.cipher.encrypt(aad.as_bytes(), &json)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO drafts (channel_id, payload_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(channel_id) DO UPDATE SET payload_enc = excluded.payload_enc, updated_at_ms = excluded.updated_at_ms",
                params![channel_id, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn load_draft(&self, channel_id: &str) -> Result<Option<DraftPayload>, MobileError> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_enc FROM drafts WHERE channel_id = ?1",
                params![channel_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(enc) = row else {
            return Ok(None);
        };
        let aad = format!("drafts:{}:{channel_id}", self.partition_key);
        let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
        let draft: DraftPayload = serde_json::from_slice(&pt).map_err(|e| {
            MobileError::storage("deserialize_error", "解析草稿失败。", e.to_string())
        })?;
        Ok(Some(draft))
    }

    pub fn list_draft_channel_ids(&self) -> Result<Vec<String>, MobileError> {
        let mut stmt = self
            .conn
            .prepare("SELECT channel_id FROM drafts ORDER BY updated_at_ms DESC")
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql_err)?);
        }
        Ok(out)
    }

    // ---- outbox_items ----

    pub fn upsert_outbox_item(&self, entry: &OutboxMessageEntry) -> Result<(), MobileError> {
        let json = serde_json::to_vec(entry).map_err(|e| {
            MobileError::storage("serialize_error", "序列化发件箱条目失败。", e.to_string())
        })?;
        let aad = format!("outbox_items:{}:{}", self.partition_key, entry.client_id);
        let enc = self.cipher.encrypt(aad.as_bytes(), &json)?;
        let status_str = status_to_str(entry.status);
        self.conn
            .execute(
                "INSERT INTO outbox_items (client_id, channel_id, status, payload_enc, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(client_id) DO UPDATE SET
                   status = excluded.status,
                   payload_enc = excluded.payload_enc,
                   updated_at_ms = excluded.updated_at_ms",
                params![
                    entry.client_id,
                    entry.channel_id,
                    status_str,
                    enc,
                    entry.created_at_ms,
                    entry.updated_at_ms
                ],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    /// Insert an outbox entry only if `client_id` does not already exist (idempotent migration).
    pub fn insert_outbox_if_absent(&self, entry: &OutboxMessageEntry) -> Result<bool, MobileError> {
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM outbox_items WHERE client_id = ?1",
                params![entry.client_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        if existing.is_some() {
            return Ok(false);
        }
        self.upsert_outbox_item(entry)?;
        Ok(true)
    }

    pub fn get_outbox_item(
        &self,
        client_id: &str,
    ) -> Result<Option<OutboxMessageEntry>, MobileError> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_enc FROM outbox_items WHERE client_id = ?1",
                params![client_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(enc) = row else {
            return Ok(None);
        };
        let aad = format!("outbox_items:{}:{client_id}", self.partition_key);
        let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
        let entry: OutboxMessageEntry = serde_json::from_slice(&pt).map_err(|e| {
            MobileError::storage("deserialize_error", "解析发件箱条目失败。", e.to_string())
        })?;
        Ok(Some(entry))
    }

    pub fn list_outbox_items(
        &self,
        channel_id: Option<&str>,
    ) -> Result<Vec<OutboxMessageEntry>, MobileError> {
        let rows: Vec<(String, Vec<u8>)> = if let Some(cid) = channel_id {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT client_id, payload_enc FROM outbox_items WHERE channel_id = ?1 ORDER BY created_at_ms ASC",
                )
                .map_err(map_sql_err)?;
            let mapped = stmt
                .query_map(params![cid], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                })
                .map_err(map_sql_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(map_sql_err)?
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT client_id, payload_enc FROM outbox_items ORDER BY created_at_ms ASC",
                )
                .map_err(map_sql_err)?;
            let mapped = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                })
                .map_err(map_sql_err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(map_sql_err)?
        };
        let mut out = Vec::with_capacity(rows.len());
        for (client_id, enc) in rows {
            let aad = format!("outbox_items:{}:{client_id}", self.partition_key);
            let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
            let entry: OutboxMessageEntry = serde_json::from_slice(&pt).map_err(|e| {
                MobileError::storage("deserialize_error", "解析发件箱列表失败。", e.to_string())
            })?;
            out.push(entry);
        }
        Ok(out)
    }

    // ---- Volatile projections & atomic event application ----

    /// Clear all volatile projection tables during `snapshot.required` rebuild while preserving
    /// `secure_kv`, `drafts`, `outbox_items`, `attachment_cache_index`, `egress_consents`, `ui_preferences`.
    pub fn clear_volatile_projections(&self) -> Result<(), MobileError> {
        self.conn
            .execute_batch(
                r#"
                DELETE FROM bots;
                DELETE FROM channels;
                DELETE FROM channel_messages;
                DELETE FROM outcomes;
                DELETE FROM outcome_decisions;
                DELETE FROM routines;
                DELETE FROM library_entries;
                DELETE FROM plugin_installations;
                "#,
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    /// Persist a channel projection snapshot row (encrypted at rest).
    pub fn upsert_channel_projection(
        &self,
        id: &str,
        payload: &serde_json::Value,
    ) -> Result<(), MobileError> {
        let json = serde_json::to_vec(payload).map_err(|e| {
            MobileError::storage("serialize_error", "序列化会话投影失败。", e.to_string())
        })?;
        let aad = format!("channels:{}:{id}", self.partition_key);
        let enc = self.cipher.encrypt(aad.as_bytes(), &json)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO channels (id, payload_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET payload_enc = excluded.payload_enc, updated_at_ms = excluded.updated_at_ms",
                params![id, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    /// Atomically apply an event projection & advance `sync_cursors` inside a single SQLite transaction.
    pub fn apply_event_atomic(
        &mut self,
        sequence: i64,
        topic: &str,
        entity_id: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<(), MobileError> {
        let tx = self.conn.transaction().map_err(map_sql_err)?;
        let now = Utc::now().timestamp_millis();

        if topic.starts_with("message.") || topic.starts_with("channel.message") {
            let msg_id = payload
                .get("id")
                .or_else(|| payload.get("messageId"))
                .and_then(|v| v.as_str())
                .or(entity_id)
                .unwrap_or("unknown");
            let channel_id = payload
                .get("channelId")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let client_id = payload.get("clientId").and_then(|v| v.as_str());
            let json = serde_json::to_vec(payload).map_err(|e| {
                MobileError::storage("serialize_error", "序列化消息投影失败。", e.to_string())
            })?;
            let aad = format!("channel_messages:{}:{msg_id}", self.partition_key);
            let enc = self.cipher.encrypt(aad.as_bytes(), &json)?;
            tx.execute(
                "INSERT INTO channel_messages (id, channel_id, client_id, sequence, payload_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET payload_enc = excluded.payload_enc, sequence = excluded.sequence, updated_at_ms = excluded.updated_at_ms",
                params![msg_id, channel_id, client_id, sequence, enc, now],
            )
            .map_err(map_sql_err)?;
        }

        tx.execute(
            "INSERT INTO sync_cursors (scope, cursor, updated_at_ms)
             VALUES ('events', ?1, ?2)
             ON CONFLICT(scope) DO UPDATE SET cursor = MAX(sync_cursors.cursor, excluded.cursor), updated_at_ms = excluded.updated_at_ms",
            params![sequence, now],
        )
        .map_err(map_sql_err)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_channel_messages(
        &self,
        channel_id: &str,
    ) -> Result<Vec<serde_json::Value>, MobileError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, payload_enc FROM channel_messages WHERE channel_id = ?1 ORDER BY sequence ASC, updated_at_ms ASC",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![channel_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, enc) = row.map_err(map_sql_err)?;
            let aad = format!("channel_messages:{}:{id}", self.partition_key);
            let pt = self.cipher.decrypt(aad.as_bytes(), &enc)?;
            let val: serde_json::Value = serde_json::from_slice(&pt).map_err(|e| {
                MobileError::storage("deserialize_error", "解析消息投影失败。", e.to_string())
            })?;
            out.push(val);
        }
        Ok(out)
    }

    // ---- Content-addressed attachment cache (SHA-256, 512 MiB LRU) ----

    /// Store an attachment file into `<attachments_dir>/<sha256>`, deduplicated by SHA-256 (or `staged_id`),
    /// enforcing the 512 MiB LRU cache cap.
    pub fn cache_attachment_bytes(
        &self,
        bytes: &[u8],
        staged_id: Option<&str>,
        file_name: &str,
        mime_type: &str,
    ) -> Result<String, MobileError> {
        let sha = sha256_hex(bytes);
        let dst = self.attachments_dir.join(&sha);
        if !dst.exists() {
            std::fs::write(&dst, bytes).map_err(|e| {
                MobileError::storage(
                    "attachment_write_failed",
                    "写入附件缓存失败。",
                    format!("Failed writing cached attachment: {e}"),
                )
            })?;
        }
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO attachment_cache_index (sha256, staged_id, file_name, mime_type, byte_size, last_access_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(sha256) DO UPDATE SET
                   staged_id = COALESCE(excluded.staged_id, attachment_cache_index.staged_id),
                   last_access_ms = excluded.last_access_ms",
                params![sha, staged_id, file_name, mime_type, bytes.len() as i64, now],
            )
            .map_err(map_sql_err)?;
        self.enforce_attachment_lru_cap(ATTACHMENT_CACHE_LIMIT_BYTES)?;
        Ok(sha)
    }

    pub fn find_cached_attachment_by_staged_id(
        &self,
        staged_id: &str,
    ) -> Result<Option<String>, MobileError> {
        let sha: Option<String> = self
            .conn
            .query_row(
                "SELECT sha256 FROM attachment_cache_index WHERE staged_id = ?1",
                params![staged_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        Ok(sha)
    }

    pub fn enforce_attachment_lru_cap(&self, limit_bytes: i64) -> Result<(), MobileError> {
        let mut total: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(byte_size), 0) FROM attachment_cache_index",
                [],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        if total <= limit_bytes {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT sha256, byte_size FROM attachment_cache_index ORDER BY last_access_ms ASC",
            )
            .map_err(map_sql_err)?;
        let victims: Vec<(String, i64)> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(map_sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sql_err)?;
        for (sha, sz) in victims {
            if total <= limit_bytes {
                break;
            }
            let _ = std::fs::remove_file(self.attachments_dir.join(&sha));
            self.conn
                .execute(
                    "DELETE FROM attachment_cache_index WHERE sha256 = ?1",
                    params![sha],
                )
                .map_err(map_sql_err)?;
            total = total.saturating_sub(sz);
        }
        Ok(())
    }

    // ---- egress_consents ----

    pub fn put_egress_consent(
        &self,
        consent_key: &str,
        value_json: &[u8],
    ) -> Result<(), MobileError> {
        let aad = format!("egress_consents:{}:{consent_key}", self.partition_key);
        let enc = self.cipher.encrypt(aad.as_bytes(), value_json)?;
        let now = Utc::now().timestamp_millis();
        self.conn
            .execute(
                "INSERT INTO egress_consents (consent_key, payload_enc, updated_at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(consent_key) DO UPDATE SET payload_enc = excluded.payload_enc, updated_at_ms = excluded.updated_at_ms",
                params![consent_key, enc, now],
            )
            .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn get_egress_consent(&self, consent_key: &str) -> Result<Option<Vec<u8>>, MobileError> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload_enc FROM egress_consents WHERE consent_key = ?1",
                params![consent_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(enc) = row else {
            return Ok(None);
        };
        let aad = format!("egress_consents:{}:{consent_key}", self.partition_key);
        Ok(Some(self.cipher.decrypt(aad.as_bytes(), &enc)?))
    }
}

fn status_to_str(status: OutboxStatus) -> &'static str {
    match status {
        OutboxStatus::Pending => "pending",
        OutboxStatus::Uploading => "uploading",
        OutboxStatus::Sending => "sending",
        OutboxStatus::FailedRetryable => "failed_retryable",
        OutboxStatus::FailedTerminal => "failed_terminal",
        OutboxStatus::Reconciled => "reconciled",
    }
}
