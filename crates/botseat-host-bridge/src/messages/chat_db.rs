//! Read-only macOS `~/Library/Messages/chat.db` query engine, attachment fetcher (with HEIC→JPEG
//! conversion), and AppleScript `argv` sender (`FP-093`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    MESSAGES_ATTACHMENT_MAX_BYTES, validate_message_send, validate_messages_send_files,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::messages::body::{iso_ms, message_body, message_date, message_ms_sql, wire_attachment};
use crate::messages::{
    DEFAULT_NATIVE_CMD_TIMEOUT, NativeCmdError, NativeCommandRunner, SystemCommandRunner, sql_text,
    sqlite_query_readonly,
};

const RESULT_CHAR_BUDGET: usize = 64_000;
const TAPBACK_SQL: &str = "COALESCE(m.associated_message_type,0) BETWEEN 2000 AND 3999";
const HANDLES_SQL: &str = "(SELECT json_group_array(id) FROM (SELECT h.id FROM chat_handle_join ch JOIN handle h ON h.ROWID=ch.handle_id WHERE ch.chat_id=c.ROWID ORDER BY ch.ROWID))";
const IN_CHAT_SQL: &str = "FROM message m JOIN chat_message_join cmj ON cmj.message_id=m.ROWID JOIN chat c ON c.ROWID=cmj.chat_id";

const SEND_APPLESCRIPT: &str = r#"on run argv
set bodyText to item 1 of argv
set recipient to item 2 of argv
set targetKind to item 3 of argv
set requestedService to item 4 of argv
set payloads to {}
if bodyText is not "" then set end of payloads to bodyText
if (count of argv) > 4 then
repeat with fileIndex from 5 to (count of argv)
set end of payloads to (POSIX file (item fileIndex of argv)) as alias
end repeat
end if
set submittedCount to 0
try
tell application "Messages"
if targetKind is "chat" then
set destination to chat id recipient
else
if requestedService is "SMS" then
set targetService to first service whose service type is SMS
else
set targetService to first service whose service type is iMessage
end if
set destination to buddy recipient of targetService
end if
repeat with payload in payloads
try
send (contents of payload) to destination
on error errorMessage number errorNumber
if submittedCount is 0 and targetKind is "participant" and requestedService is "auto" and (errorMessage contains "not registered with iMessage" or errorMessage contains "not on iMessage") then
set targetService to first service whose service type is SMS
set destination to buddy recipient of targetService
send (contents of payload) to destination
else
error errorMessage number errorNumber
end if
end try
set submittedCount to submittedCount + 1
end repeat
end tell
on error errorMessage number errorNumber
if submittedCount > 0 then return "partial"
if errorNumber is -1743 then return "automation_denied"
error errorMessage number errorNumber
end try
return "submitted"
end run"#;

#[derive(Debug, Clone)]
struct ChatDbSchema {
    message_cols: BTreeSet<String>,
    attachment_cols: BTreeSet<String>,
    utf8: bool,
}

#[derive(Debug, Clone)]
struct PagingCursor {
    ms: i64,
    id: i64,
}

#[derive(Debug, Clone)]
struct TapbackRecord {
    tapback_type: i64,
    from_me: bool,
    date: String,
    emoji: Option<String>,
    handle: Option<String>,
}

/// Native Rust macOS Messages engine operating strictly read-only on `chat.db`.
pub struct MacMessages {
    runner: Arc<dyn NativeCommandRunner>,
    root: PathBuf,
    outbox: PathBuf,
    schema_cache: Mutex<Option<ChatDbSchema>>,
}

impl MacMessages {
    pub fn new(runner: Arc<dyn NativeCommandRunner>, root: PathBuf, outbox: PathBuf) -> Self {
        Self {
            runner,
            root,
            outbox,
            schema_cache: Mutex::new(None),
        }
    }

    pub fn system_default() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Self::new(
            Arc::new(SystemCommandRunner),
            home.join("Library").join("Messages"),
            home.join("Pictures").join(".botseat-messages-outbox"),
        )
    }

    pub fn chat_db_path(&self) -> PathBuf {
        self.root.join("chat.db")
    }

    async fn query(&self, sql: &str, cancel: &CancellationToken) -> Result<Vec<Value>, CoreError> {
        sqlite_query_readonly(self.runner.as_ref(), &self.chat_db_path(), sql, cancel)
            .await
            .map_err(NativeCmdError::into_core_error)
    }

    async fn schema(&self, cancel: &CancellationToken) -> Result<ChatDbSchema, CoreError> {
        if let Some(cached) = self.schema_cache.lock().await.clone() {
            return Ok(cached);
        }
        let rows = self
            .query(
                "SELECT 'message' tbl, name FROM pragma_table_info('message') \
                 UNION ALL SELECT 'attachment', name FROM pragma_table_info('attachment') \
                 UNION ALL SELECT 'encoding', encoding FROM pragma_encoding",
                cancel,
            )
            .await?;
        let mut message_cols = BTreeSet::new();
        let mut attachment_cols = BTreeSet::new();
        let mut utf8 = false;
        for row in rows {
            let tbl = row.get("tbl").and_then(Value::as_str).unwrap_or("");
            let name = row.get("name").and_then(Value::as_str).unwrap_or("");
            match tbl {
                "message" => {
                    message_cols.insert(name.to_owned());
                }
                "attachment" => {
                    attachment_cols.insert(name.to_owned());
                }
                "encoding" if name.eq_ignore_ascii_case("UTF-8") => {
                    utf8 = true;
                }
                _ => {}
            }
        }
        let schema = ChatDbSchema {
            message_cols,
            attachment_cols,
            utf8,
        };
        *self.schema_cache.lock().await = Some(schema.clone());
        Ok(schema)
    }

    pub async fn find_chats(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        let limit = clamped_limit(args.get("limit"), 50, 500)?;
        let mut where_parts = vec!["1=1".to_owned()];

        if let Some(dn_val) = args.get("displayName").filter(|v| !v.is_null()) {
            let dn = require_str(dn_val, "displayName")?;
            where_parts.push(format!("COALESCE(c.display_name,'')={}", sql_text(dn)));
        }
        if let Some(h_val) = args.get("handle").filter(|v| !v.is_null()) {
            let handle = require_str(h_val, "handle")?;
            let esc = sql_text(handle);
            where_parts.push(format!(
                "(c.chat_identifier={esc} OR EXISTS(SELECT 1 FROM chat_handle_join ch JOIN handle h ON h.ROWID=ch.handle_id WHERE ch.chat_id=c.ROWID AND h.id={esc}))"
            ));
        }

        let last_ms = message_ms_sql("l.lastDate");
        let sql = format!(
            "SELECT COUNT(*) OVER() total, c.ROWID id, c.guid, c.chat_identifier identifier, \
             c.display_name displayName, c.service_name service, {HANDLES_SQL} handles, l.lastDate \
             FROM chat c \
             LEFT JOIN (SELECT chat_id, CAST(MAX(message_date) AS TEXT) lastDate FROM chat_message_join GROUP BY chat_id) l ON l.chat_id=c.ROWID \
             WHERE {} \
             ORDER BY {last_ms}=0, {last_ms} DESC, c.ROWID \
             LIMIT {}",
            where_parts.join(" AND "),
            limit + 1
        );
        let rows = self.query(&sql, cancel).await?;
        let total = rows
            .first()
            .and_then(|r| val_i64(r.get("total")))
            .unwrap_or(0);

        let mut chats = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut obj = serde_json::Map::new();
            obj.insert("id".to_owned(), json!(val_i64(row.get("id")).unwrap_or(0)));
            obj.insert("guid".to_owned(), json!(val_str(row.get("guid"))));
            obj.insert(
                "identifier".to_owned(),
                json!(val_str(row.get("identifier"))),
            );
            if let Some(dn) = row
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj.insert("displayName".to_owned(), json!(dn));
            }
            obj.insert("service".to_owned(), json!(val_str(row.get("service"))));
            obj.insert("handles".to_owned(), parse_json_array(row.get("handles")));
            if let Some(ld) = message_date(row.get("lastDate")) {
                obj.insert("lastDate".to_owned(), json!(ld));
            }
            chats.push(Value::Object(obj));
        }

        let (taken, cause) = take_with_budget(chats, limit);
        let mut out = json!({
            "kind": "find-chats",
            "chats": taken,
            "total": total,
            "people": {},
        });
        if let Some(c) = cause {
            out["truncated"] = json!(c);
        }
        Ok(out)
    }

    pub async fn activity(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        let since_ms = iso_ms(args.get("since"), "since")?;
        let since_sec = (since_ms as f64) / 1000.0 - 978_307_200.0;
        let until_clause = match args.get("until").filter(|v| !v.is_null()) {
            Some(u_val) => {
                let until_ms = iso_ms(Some(u_val), "until")?;
                let until_sec = (until_ms as f64) / 1000.0 - 978_307_200.0;
                if until_sec <= since_sec {
                    return Err(CoreError::validation(
                        "invalid_time_window",
                        "until must be after since",
                    ));
                }
                format!(" AND seconds<{until_sec}")
            }
            None => String::new(),
        };

        let schema = self.schema(cancel).await?;
        let item_type_guard = if schema.message_cols.contains("item_type") {
            "COALESCE(m.item_type,0)=0"
        } else {
            "1=1"
        };

        let sql = format!(
            "SELECT a.chatGuid, a.count, c.display_name displayName, {HANDLES_SQL} handles \
             FROM ( \
               SELECT chatGuid, COUNT(*) count, MAX(seconds) latest \
               FROM ( \
                 SELECT c.guid chatGuid, CASE WHEN m.date>1e12 THEN m.date/1e9 ELSE m.date END seconds \
                 {IN_CHAT_SQL} \
                 WHERE NOT {TAPBACK_SQL} AND {item_type_guard} \
               ) \
               WHERE seconds>={since_sec}{until_clause} \
               GROUP BY chatGuid \
             ) a \
             LEFT JOIN chat c ON c.guid=a.chatGuid \
             ORDER BY a.latest DESC"
        );
        let rows = self.query(&sql, cancel).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut obj = serde_json::Map::new();
            obj.insert("chatGuid".to_owned(), json!(val_str(row.get("chatGuid"))));
            obj.insert(
                "count".to_owned(),
                json!(val_i64(row.get("count")).unwrap_or(0)),
            );
            obj.insert("handles".to_owned(), parse_json_array(row.get("handles")));
            if let Some(dn) = row
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj.insert("displayName".to_owned(), json!(dn));
            }
            items.push(Value::Object(obj));
        }

        Ok(json!({
            "kind": "activity",
            "items": items,
            "people": {},
        }))
    }

    pub async fn chat_items(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        let limit = clamped_limit(args.get("limit"), 50, 200)?;
        let before = parse_cursor(args.get("before"))?;
        let scope = match args.get("chatGuid").filter(|v| !v.is_null()) {
            Some(v) => format!("c.guid={}", sql_text(require_str(v, "chatGuid")?)),
            None => "1=1".to_owned(),
        };
        let key = message_ms_sql("m.date");
        let below = match &before {
            Some(c) => format!(
                " AND ({key}<{} OR ({key}={} AND m.ROWID<{}))",
                c.ms, c.ms, c.id
            ),
            None => String::new(),
        };
        let sql = format!(
            "SELECT (SELECT COUNT(*) {IN_CHAT_SQL} WHERE {scope} AND NOT {TAPBACK_SQL}) total, \
             m.ROWID id, cmj.chat_id chatId \
             {IN_CHAT_SQL} \
             WHERE {scope} AND NOT {TAPBACK_SQL}{below} \
             ORDER BY {key} DESC, m.ROWID DESC \
             LIMIT {}",
            limit + 1
        );
        let rows = self.query(&sql, cancel).await?;
        let total = if let Some(first) = rows.first() {
            val_i64(first.get("total")).unwrap_or(0)
        } else {
            let cnt_sql =
                format!("SELECT COUNT(*) total {IN_CHAT_SQL} WHERE {scope} AND NOT {TAPBACK_SQL}");
            self.query(&cnt_sql, cancel)
                .await?
                .first()
                .and_then(|r| val_i64(r.get("total")))
                .unwrap_or(0)
        };
        let keys: Vec<(i64, i64)> = rows
            .iter()
            .filter_map(|r| Some((val_i64(r.get("id"))?, val_i64(r.get("chatId"))?)))
            .collect();
        let (items, cause) = self.build_page(&keys, limit, &scope, cancel).await?;
        Ok(build_paged_envelope("items", items, cause, total))
    }

    pub async fn search(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        let limit = clamped_limit(args.get("limit"), 25, 100)?;
        let before = parse_cursor(args.get("before"))?;
        let query_str = require_str(args.get("query").unwrap_or(&Value::Null), "query")?;
        let needle = query_str.to_lowercase();
        let schema = self.schema(cancel).await?;
        let item_type_guard = if schema.message_cols.contains("item_type") {
            "COALESCE(m.item_type,0)=0"
        } else {
            "1=1"
        };
        let key_sql = message_ms_sql("m.date");

        // Scan in bounded batches and evaluate against the authoritative Rust `message_body`
        // decoder (using an optional ASCII pre-filter in SQL when database is UTF-8 for speed).
        let mut matches: Vec<(i64, i64, i64)> = Vec::new();
        if schema.utf8 && needle.is_ascii() && !needle.is_empty() {
            let n_sql = sql_text(&needle);
            let prefilter = format!(
                "(instr(lower(COALESCE(m.text,'')),{n_sql})>0 OR instr(lower(replace(CAST(COALESCE(m.attributedBody,X'') AS TEXT),char(65532),'')),{n_sql})>0)"
            );
            let sql = format!(
                "SELECT m.ROWID id, cmj.chat_id chatId, {key_sql} ms, m.text, hex(m.attributedBody) bodyHex \
                 {IN_CHAT_SQL} \
                 WHERE NOT {TAPBACK_SQL} AND {item_type_guard} AND {prefilter}"
            );
            let rows = self.query(&sql, cancel).await?;
            for row in &rows {
                let body = message_body(
                    row.get("text").and_then(Value::as_str),
                    row.get("bodyHex").and_then(Value::as_str),
                );
                if body.text.to_lowercase().contains(&needle)
                    && let (Some(id), Some(cid), Some(ms)) = (
                        val_i64(row.get("id")),
                        val_i64(row.get("chatId")),
                        val_i64(row.get("ms")),
                    )
                {
                    matches.push((id, cid, ms));
                }
            }
        } else {
            let mut last_id = 0i64;
            let mut last_chat_id = -1i64;
            loop {
                if cancel.is_cancelled() {
                    return Err(CoreError::conflict("cancelled", "Search cancelled"));
                }
                let sql = format!(
                    "SELECT m.ROWID id, cmj.chat_id chatId, {key_sql} ms, m.text, hex(m.attributedBody) bodyHex \
                     {IN_CHAT_SQL} \
                     WHERE NOT {TAPBACK_SQL} AND {item_type_guard} \
                       AND (m.ROWID>{last_id} OR (m.ROWID={last_id} AND cmj.chat_id>{last_chat_id})) \
                     ORDER BY m.ROWID, cmj.chat_id \
                     LIMIT 2000"
                );
                let rows = self.query(&sql, cancel).await?;
                for row in &rows {
                    let body = message_body(
                        row.get("text").and_then(Value::as_str),
                        row.get("bodyHex").and_then(Value::as_str),
                    );
                    if body.text.to_lowercase().contains(&needle)
                        && let (Some(id), Some(cid), Some(ms)) = (
                            val_i64(row.get("id")),
                            val_i64(row.get("chatId")),
                            val_i64(row.get("ms")),
                        )
                    {
                        matches.push((id, cid, ms));
                    }
                }
                if rows.len() < 2000 {
                    break;
                }
                if let Some(last) = rows.last() {
                    last_id = val_i64(last.get("id")).unwrap_or(last_id);
                    last_chat_id = val_i64(last.get("chatId")).unwrap_or(last_chat_id);
                } else {
                    break;
                }
            }
        }

        let total = matches.len() as i64;
        matches.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));
        let filtered: Vec<(i64, i64)> = matches
            .into_iter()
            .filter(|(id, _, ms)| {
                before
                    .as_ref()
                    .is_none_or(|b| *ms < b.ms || (*ms == b.ms && *id < b.id))
            })
            .take(limit + 1)
            .map(|(id, cid, _)| (id, cid))
            .collect();

        let (items, cause) = self.build_page(&filtered, limit, "1=1", cancel).await?;
        Ok(build_paged_envelope("search", items, cause, total))
    }

    pub async fn fetch_attachment(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        let message_guid = require_str(
            args.get("messageGuid").unwrap_or(&Value::Null),
            "messageGuid",
        )?;
        let attachment_guid = require_str(
            args.get("attachmentGuid").unwrap_or(&Value::Null),
            "attachmentGuid",
        )?;

        let sql = format!(
            "SELECT a.filename, a.mime_type, a.transfer_name, a.total_bytes \
             FROM attachment a \
             JOIN message_attachment_join ma ON ma.attachment_id=a.ROWID \
             JOIN message m ON m.ROWID=ma.message_id \
             WHERE m.guid={} AND a.guid={} \
             LIMIT 1",
            sql_text(message_guid),
            sql_text(attachment_guid)
        );
        let rows = self.query(&sql, cancel).await?;
        let Some(item) = rows.first() else {
            return Err(CoreError::not_found(
                "attachment_unavailable",
                "Attachment is unavailable or has not downloaded to this Mac",
            ));
        };
        let Some(raw_filename) = item
            .get("filename")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(CoreError::not_found(
                "attachment_unavailable",
                "Attachment is unavailable or has not downloaded to this Mac",
            ));
        };

        let expanded = if let Some(rest) = raw_filename.strip_prefix("~/") {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            home.join(rest)
        } else {
            PathBuf::from(raw_filename)
        };

        let real_path = tokio::fs::canonicalize(&expanded).await.map_err(|_| {
            CoreError::not_found(
                "attachment_unavailable",
                "Attachment is unavailable or has not downloaded to this Mac",
            )
        })?;
        let allowed_root = tokio::fs::canonicalize(self.root.join("Attachments"))
            .await
            .map_err(|_| {
                CoreError::forbidden(
                    "attachment_outside_root",
                    "Attachment is outside the Messages attachment directory",
                )
            })?;
        if !real_path.starts_with(&allowed_root) || real_path == allowed_root {
            return Err(CoreError::forbidden(
                "attachment_outside_root",
                "Attachment is outside the Messages attachment directory",
            ));
        }

        let meta = tokio::fs::metadata(&real_path).await.map_err(|_| {
            CoreError::not_found(
                "attachment_unavailable",
                "Attachment is unavailable or has not downloaded to this Mac",
            )
        })?;
        if !meta.is_file() || meta.len() > MESSAGES_ATTACHMENT_MAX_BYTES as u64 {
            return Err(CoreError::validation(
                "attachment_too_large",
                "Attachment is not a regular file or exceeds 100 MiB",
            ));
        }

        let mime = item
            .get("mime_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let transfer_name = item
            .get("transfer_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let fallback_name = real_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment")
            .to_owned();
        let base_name = transfer_name
            .as_deref()
            .and_then(|s| Path::new(s).file_name().and_then(|n| n.to_str()))
            .unwrap_or(&fallback_name)
            .to_owned();

        let is_heic = real_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"))
            || mime.eq_ignore_ascii_case("image/heic")
            || mime.eq_ignore_ascii_case("image/heif");

        if is_heic {
            let tmp_dir = tempfile::tempdir().map_err(|e| {
                CoreError::unavailable("tempdir_failed", format!("Failed creating temp dir: {e}"))
            })?;
            let target = tmp_dir.path().join("image.jpg");
            self.runner
                .run(
                    "/usr/bin/sips",
                    &[
                        "-s".to_owned(),
                        "format".to_owned(),
                        "jpeg".to_owned(),
                        real_path.to_string_lossy().into_owned(),
                        "--out".to_owned(),
                        target.to_string_lossy().into_owned(),
                    ],
                    None,
                    DEFAULT_NATIVE_CMD_TIMEOUT,
                    cancel,
                )
                .await
                .map_err(NativeCmdError::into_core_error)?;
            let jpg_bytes = tokio::fs::read(&target).await.map_err(|e| {
                CoreError::unavailable(
                    "attachment_read_failed",
                    format!("Read converted JPEG: {e}"),
                )
            })?;
            let out_name = replace_heic_extension(&base_name);
            return Ok(json!({
                "filename": out_name,
                "mime": "image/jpeg",
                "bytesBase64": B64.encode(&jpg_bytes),
                "convertedFrom": if mime.is_empty() { "image/heic" } else { &mime },
            }));
        }

        let bytes = tokio::fs::read(&real_path).await.map_err(|e| {
            CoreError::unavailable("attachment_read_failed", format!("Read attachment: {e}"))
        })?;
        Ok(json!({
            "filename": base_name,
            "mime": if mime.is_empty() { "application/octet-stream" } else { &mime },
            "bytesBase64": B64.encode(&bytes),
        }))
    }

    pub async fn send_message(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, NativeCmdError> {
        let attachments = validate_messages_send_files(args.get("attachments"))
            .map_err(|e| NativeCmdError::new(e.code(), e.message()))?;
        let send = validate_message_send(args, !attachments.is_empty())
            .map_err(|e| NativeCmdError::new(e.code(), e.message()))?;
        if send.attachment_paths.is_some() {
            return Err(NativeCmdError::new(
                "imessage_send_invalid",
                "Attachment paths must be copied from the box before sending to the Mac",
            ));
        }

        if let Some(ref chat_id) = send.chat_id {
            let rows = self
                .query(
                    &format!(
                        "SELECT guid FROM chat WHERE guid={} LIMIT 1",
                        sql_text(chat_id)
                    ),
                    cancel,
                )
                .await
                .map_err(|e| NativeCmdError::new(e.code(), e.message()))?;
            if rows.is_empty() {
                return Err(NativeCmdError::new(
                    "chat_not_found",
                    "Chat GUID is no longer available",
                ));
            }
        }

        let previous_id: Option<i64> = self
            .query("SELECT COALESCE(MAX(ROWID),0) id FROM message", cancel)
            .await
            .ok()
            .and_then(|rows| rows.first().and_then(|r| val_i64(r.get("id"))));

        // Stage attachments inside private outbox under ~/Pictures/.botseat-messages-outbox
        // because imagent reads file aliases asynchronously after AppleScript returns.
        let mut staged_dir: Option<PathBuf> = None;
        let mut staged_paths: Vec<String> = Vec::new();
        let mut staged_meta: Vec<Value> = Vec::new();

        if !attachments.is_empty() {
            tokio::fs::create_dir_all(&self.outbox)
                .await
                .map_err(|e| NativeCmdError::new("outbox_failed", format!("Create outbox: {e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = tokio::fs::set_permissions(
                    &self.outbox,
                    std::fs::Permissions::from_mode(0o700),
                )
                .await;
            }
            let dir = self
                .outbox
                .join(format!("send-{}", Uuid::now_v7().simple()));
            tokio::fs::create_dir_all(&dir).await.map_err(|e| {
                NativeCmdError::new("outbox_failed", format!("Create send dir: {e}"))
            })?;
            staged_dir = Some(dir.clone());

            for (idx, file) in attachments.iter().enumerate() {
                let bytes = B64.decode(&file.bytes_base64).map_err(|e| {
                    NativeCmdError::new("imessage_send_invalid", format!("Invalid base64: {e}"))
                })?;
                let parent = dir.join(idx.to_string());
                tokio::fs::create_dir_all(&parent).await.map_err(|e| {
                    NativeCmdError::new("outbox_failed", format!("Create attachment dir: {e}"))
                })?;
                let path = parent.join(&file.file_name);
                tokio::fs::write(&path, &bytes).await.map_err(|e| {
                    NativeCmdError::new("outbox_failed", format!("Write attachment: {e}"))
                })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                            .await;
                }
                staged_paths.push(path.to_string_lossy().into_owned());
                staged_meta.push(json!({
                    "fileName": file.file_name,
                    "byteSize": bytes.len(),
                }));
            }
        }

        if cancel.is_cancelled() {
            if let Some(dir) = staged_dir {
                let _ = tokio::fs::remove_dir_all(dir).await;
            }
            return Err(NativeCmdError::new("cancelled", "Send cancelled"));
        }

        let recipient = send
            .chat_id
            .as_deref()
            .or(send.to.as_deref())
            .unwrap_or("")
            .to_owned();
        let target_kind = if send.chat_id.is_some() {
            "chat"
        } else {
            "participant"
        };
        let requested_service = send.service.as_deref().unwrap_or("auto");

        let mut osascript_args = vec![
            "-e".to_owned(),
            SEND_APPLESCRIPT.to_owned(),
            send.text.clone(),
            recipient,
            target_kind.to_owned(),
            requested_service.to_owned(),
        ];
        osascript_args.extend(staged_paths);

        let run_res = self
            .runner
            .run(
                "/usr/bin/osascript",
                &osascript_args,
                None,
                Duration::from_secs(60),
                cancel,
            )
            .await;

        let submitted = match run_res {
            Ok(out) => out.trim().to_owned(),
            Err(err) => {
                if !attachments.is_empty() {
                    return Err(NativeCmdError::new(
                        "send_uncertain",
                        "Messages send outcome is uncertain; some items may have been sent. Check ChatItems and do not resend automatically.",
                    ));
                }
                return Err(err);
            }
        };

        if submitted == "automation_denied" {
            if let Some(dir) = staged_dir {
                let _ = tokio::fs::remove_dir_all(dir).await;
            }
            return Err(NativeCmdError::new(
                "automation_denied",
                "macOS refused to let BotSeat control Messages (Automation)",
            ));
        }

        if submitted != "submitted" {
            return Err(NativeCmdError::new(
                "send_uncertain",
                "Messages send outcome is uncertain; some items may have been sent. Check ChatItems and do not resend automatically.",
            ));
        }

        let mut verified = false;
        if let Some(prev_id) = previous_id
            && attachments.is_empty()
        {
            let target_filter = if let Some(ref chat_id) = send.chat_id {
                format!(
                    "EXISTS(SELECT 1 FROM chat_message_join cm JOIN chat c ON c.ROWID=cm.chat_id WHERE cm.message_id=m.ROWID AND c.guid={})",
                    sql_text(chat_id)
                )
            } else {
                format!(
                    "EXISTS(SELECT 1 FROM chat_message_join cm JOIN chat_handle_join ch ON ch.chat_id=cm.chat_id JOIN handle h ON h.ROWID=ch.handle_id WHERE cm.message_id=m.ROWID AND h.id={})",
                    sql_text(send.to.as_deref().unwrap_or(""))
                )
            };
            let verify_sql = format!(
                "SELECT m.guid, m.text, hex(m.attributedBody) bodyHex \
                 FROM message m \
                 WHERE m.ROWID>{prev_id} AND m.is_from_me=1 AND {target_filter} \
                 ORDER BY m.ROWID DESC LIMIT 25"
            );
            if let Ok(rows) = self.query(&verify_sql, cancel).await {
                verified = rows.iter().any(|r| {
                    message_body(
                        r.get("text").and_then(Value::as_str),
                        r.get("bodyHex").and_then(Value::as_str),
                    )
                    .text
                        == send.text
                });
            }
        }

        let mut out = json!({
            "kind": "send",
            "text": send.text,
            "verified": verified,
            "via": if send.chat_id.is_some() { "chat_id" } else { "participant" },
            "service": send
                .chat_id
                .as_deref()
                .and_then(|g| g.split(';').next())
                .or(send.service.as_deref())
                .unwrap_or("auto"),
        });
        if !staged_meta.is_empty() {
            out["attachments"] = Value::Array(staged_meta);
        }
        if let Some(ref to) = send.to {
            out["to"] = json!(to);
        }
        if let Some(ref cid) = send.chat_id {
            out["chatId"] = json!(cid);
        }
        Ok(out)
    }

    async fn build_page(
        &self,
        keys: &[(i64, i64)],
        limit: usize,
        tapback_scope: &str,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Value>, Option<&'static str>), CoreError> {
        if keys.is_empty() {
            return Ok((Vec::new(), None));
        }
        let attachment_order = if tapback_scope == "1=1" {
            "maj.ROWID"
        } else {
            "maj.attachment_id"
        };
        let schema = self.schema(cancel).await?;
        let col = |name: &str| {
            if schema.message_cols.contains(name) {
                format!("m.{name}")
            } else {
                "NULL".to_owned()
            }
        };
        let date_col = |name: &str| {
            if schema.message_cols.contains(name) {
                format!("CAST(m.{name} AS TEXT)")
            } else {
                "NULL".to_owned()
            }
        };
        let uti_col = if schema.attachment_cols.contains("uti") {
            "a.uti"
        } else {
            "NULL"
        };
        let pairs = keys
            .iter()
            .map(|(id, cid)| format!("({id},{cid})"))
            .collect::<Vec<_>>()
            .join(",");

        let sql = format!(
            "SELECT m.ROWID id, cmj.chat_id chatId, m.guid, c.guid chatGuid, m.text, \
             hex(m.attributedBody) bodyHex, h.id handle, m.service, CAST(m.date AS TEXT) date, \
             m.is_from_me fromMe, {} itemType, {} groupTitle, {} groupActionType, \
             {} threadOriginatorGuid, {} replyToGuid, {} dateEdited, {} dateRetracted, \
             (SELECT json_group_array(json_object('id',a.ROWID,'guid',a.guid,'filename',a.filename,'transferName',a.transfer_name,'mime',a.mime_type,'uti',{uti_col},'totalBytes',a.total_bytes)) \
              FROM (SELECT a.*, maj.ROWID joinId FROM message_attachment_join maj JOIN attachment a ON a.ROWID=maj.attachment_id WHERE maj.message_id=m.ROWID ORDER BY {attachment_order}) a) attachments \
             {IN_CHAT_SQL} \
             LEFT JOIN handle h ON h.ROWID=m.handle_id \
             WHERE (m.ROWID, cmj.chat_id) IN (VALUES {pairs})",
            col("item_type"),
            col("group_title"),
            col("group_action_type"),
            col("thread_originator_guid"),
            col("reply_to_guid"),
            date_col("date_edited"),
            date_col("date_retracted"),
        );

        let rows = self.query(&sql, cancel).await?;
        let mut by_key: BTreeMap<(i64, i64), Value> = BTreeMap::new();
        for row in rows {
            if let (Some(id), Some(cid)) = (val_i64(row.get("id")), val_i64(row.get("chatId"))) {
                by_key.insert((id, cid), row);
            }
        }
        let ordered: Vec<Value> = keys.iter().filter_map(|k| by_key.get(k).cloned()).collect();

        let msg_guids: Vec<String> = ordered
            .iter()
            .filter(|r| val_i64(r.get("itemType")).unwrap_or(0) == 0)
            .filter_map(|r| r.get("guid").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let tapbacks = self
            .load_tapbacks(&msg_guids, tapback_scope, &schema, cancel)
            .await?;

        let mut items = Vec::with_capacity(ordered.len());
        for row in &ordered {
            let date = message_date(row.get("date"))
                .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned());
            let item_type = val_i64(row.get("itemType")).unwrap_or(0);
            let handle = row
                .get("handle")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());

            if item_type != 0 {
                let mut ev = serde_json::Map::new();
                ev.insert("kind".to_owned(), json!("event"));
                ev.insert("id".to_owned(), json!(val_i64(row.get("id")).unwrap_or(0)));
                ev.insert("guid".to_owned(), json!(val_str(row.get("guid"))));
                ev.insert("chatGuid".to_owned(), json!(val_str(row.get("chatGuid"))));
                ev.insert("date".to_owned(), json!(date));
                ev.insert("itemType".to_owned(), json!(item_type));
                if let Some(gat) = val_i64(row.get("groupActionType")) {
                    ev.insert("groupActionType".to_owned(), json!(gat));
                }
                if let Some(gt) = row
                    .get("groupTitle")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    ev.insert("groupTitle".to_owned(), json!(gt));
                }
                if let Some(h) = handle {
                    ev.insert("handle".to_owned(), json!(h));
                }
                items.push(Value::Object(ev));
                continue;
            }

            let guid = val_str(row.get("guid"));
            let body = message_body(
                row.get("text").and_then(Value::as_str),
                row.get("bodyHex").and_then(Value::as_str),
            );
            let raw_atts = parse_json_array(row.get("attachments"));
            let attachments: Vec<Value> = raw_atts
                .as_array()
                .map(|arr| arr.iter().map(wire_attachment).collect())
                .unwrap_or_default();
            let tb_list: Vec<Value> = tapbacks
                .get(&guid)
                .map(|list| {
                    list.iter()
                        .map(|t| {
                            let mut m = serde_json::Map::new();
                            m.insert("type".to_owned(), json!(t.tapback_type));
                            m.insert("fromMe".to_owned(), json!(t.from_me));
                            m.insert("date".to_owned(), json!(t.date));
                            if let Some(ref e) = t.emoji {
                                m.insert("emoji".to_owned(), json!(e));
                            }
                            if let Some(ref h) = t.handle {
                                m.insert("handle".to_owned(), json!(h));
                            }
                            Value::Object(m)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut msg = serde_json::Map::new();
            msg.insert("kind".to_owned(), json!("message"));
            msg.insert("id".to_owned(), json!(val_i64(row.get("id")).unwrap_or(0)));
            msg.insert("guid".to_owned(), json!(guid));
            msg.insert("chatGuid".to_owned(), json!(val_str(row.get("chatGuid"))));
            msg.insert("date".to_owned(), json!(date));
            msg.insert(
                "fromMe".to_owned(),
                json!(val_i64(row.get("fromMe")).unwrap_or(0) == 1),
            );
            msg.insert("service".to_owned(), json!(val_str(row.get("service"))));
            msg.insert(
                "body".to_owned(),
                serde_json::to_value(&body).unwrap_or_else(|_| json!({})),
            );
            msg.insert("tapbacks".to_owned(), Value::Array(tb_list));
            msg.insert("attachments".to_owned(), Value::Array(attachments));
            if let Some(h) = handle {
                msg.insert("handle".to_owned(), json!(h));
            }
            if let Some(rt) = row
                .get("replyToGuid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.insert("replyToGuid".to_owned(), json!(rt));
            }
            if let Some(to) = row
                .get("threadOriginatorGuid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.insert("threadOriginatorGuid".to_owned(), json!(to));
            }
            if let Some(ed) = message_date(row.get("dateEdited")) {
                msg.insert("edited".to_owned(), json!({ "date": ed }));
            }
            if let Some(un) = message_date(row.get("dateRetracted")) {
                msg.insert("unsent".to_owned(), json!({ "date": un }));
            }
            items.push(Value::Object(msg));
        }

        let (mut taken, cause) = take_with_budget(items, limit);
        taken.reverse();
        Ok((taken, cause))
    }

    async fn load_tapbacks(
        &self,
        guids: &[String],
        scope: &str,
        schema: &ChatDbSchema,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<String, Vec<TapbackRecord>>, CoreError> {
        let mut folded: BTreeMap<String, Vec<TapbackRecord>> = BTreeMap::new();
        if guids.is_empty() {
            return Ok(folded);
        }
        let emoji_col = if schema.message_cols.contains("associated_message_emoji") {
            "m.associated_message_emoji"
        } else {
            "NULL"
        };
        let target_expr = "CASE WHEN instr(m.associated_message_guid,'/')>0 \
            THEN substr(m.associated_message_guid,instr(m.associated_message_guid,'/')+1) \
            WHEN substr(m.associated_message_guid,1,3)='bp:' \
            THEN substr(m.associated_message_guid,4) \
            ELSE m.associated_message_guid END";
        let in_list = guids
            .iter()
            .map(|g| sql_text(g))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT {target_expr} target, m.associated_message_type type, m.is_from_me fromMe, \
             CAST(m.date AS TEXT) date, {emoji_col} emoji, h.id handle \
             {IN_CHAT_SQL} \
             LEFT JOIN handle h ON h.ROWID=m.handle_id \
             WHERE m.associated_message_guid IS NOT NULL AND {TAPBACK_SQL} AND {scope} \
               AND {target_expr} IN ({in_list}) \
             ORDER BY m.date, m.ROWID"
        );
        let rows = self.query(&sql, cancel).await?;
        for row in rows {
            let target = val_str(row.get("target"));
            if target.is_empty() {
                continue;
            }
            let tb_type = val_i64(row.get("type")).unwrap_or(0);
            let from_me = val_i64(row.get("fromMe")).unwrap_or(0) == 1;
            let emoji = row
                .get("emoji")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let handle = row
                .get("handle")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let list = folded.entry(target).or_default();
            if tb_type < 3000 {
                list.push(TapbackRecord {
                    tapback_type: tb_type,
                    from_me,
                    date: message_date(row.get("date"))
                        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned()),
                    emoji,
                    handle,
                });
            } else if let Some(idx) = list.iter().rposition(|t| {
                t.tapback_type == tb_type - 1000
                    && t.from_me == from_me
                    && t.handle == handle
                    && t.emoji == emoji
            }) {
                list.remove(idx);
            }
        }
        Ok(folded)
    }
}

fn require_str<'a>(val: &'a Value, key: &str) -> Result<&'a str, CoreError> {
    let Some(s) = val.as_str() else {
        return Err(CoreError::validation(
            "invalid_arguments",
            format!("{key} is required and must be at most 16000 characters"),
        ));
    };
    if s.trim().is_empty() || s.len() > 16_000 {
        return Err(CoreError::validation(
            "invalid_arguments",
            format!("{key} is required and must be at most 16000 characters"),
        ));
    }
    Ok(s)
}

fn clamped_limit(
    val: Option<&Value>,
    default_val: usize,
    max_val: usize,
) -> Result<usize, CoreError> {
    match val {
        None | Some(Value::Null) => Ok(default_val),
        Some(Value::Number(n)) => {
            let Some(i) = n.as_i64() else {
                return Err(CoreError::validation(
                    "invalid_arguments",
                    "limit must be a positive integer",
                ));
            };
            Ok((i.max(1) as usize).min(max_val))
        }
        Some(_) => Err(CoreError::validation(
            "invalid_arguments",
            "limit must be a positive integer",
        )),
    }
}

fn parse_cursor(val: Option<&Value>) -> Result<Option<PagingCursor>, CoreError> {
    let Some(v) = val.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(obj) = v.as_object() else {
        return Err(CoreError::validation(
            "invalid_cursor",
            "Invalid paging cursor",
        ));
    };
    let Some(id) = obj.get("id").and_then(Value::as_i64) else {
        return Err(CoreError::validation(
            "invalid_cursor",
            "Invalid paging cursor",
        ));
    };
    let ms = iso_ms(obj.get("date"), "before.date")?;
    Ok(Some(PagingCursor { ms, id }))
}

fn take_with_budget(items: Vec<Value>, limit: usize) -> (Vec<Value>, Option<&'static str>) {
    let mut taken = Vec::new();
    let mut chars = 2usize;
    for item in items {
        if taken.len() >= limit {
            return (taken, Some("limit"));
        }
        let sz =
            serde_json::to_string(&item).map_or(0, |s| s.len()) + usize::from(!taken.is_empty());
        if !taken.is_empty() && chars + sz > RESULT_CHAR_BUDGET {
            return (taken, Some("bytes"));
        }
        taken.push(item);
        chars += sz;
    }
    (taken, None)
}

fn build_paged_envelope(
    kind: &str,
    items: Vec<Value>,
    cause: Option<&'static str>,
    total: i64,
) -> Value {
    let oldest = items.first().cloned();
    let mut out = json!({
        "kind": kind,
        "items": items,
        "total": total,
        "people": {},
    });
    if let (Some(c), Some(old)) = (cause, oldest) {
        out["truncated"] = json!(c);
        out["nextBefore"] = json!({
            "date": old["date"],
            "id": old["id"],
        });
    }
    out
}

fn val_str(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_owned()
}

fn val_i64(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    match val {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn parse_json_array(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Array(arr)) => Value::Array(arr.clone()),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([])),
        _ => json!([]),
    }
}

fn replace_heic_extension(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".heic") || lower.ends_with(".heif") {
        format!("{}.jpg", &name[..name.len() - 5])
    } else {
        format!("{name}.jpg")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn create_test_chat_db(db_path: &Path, legacy_schema: bool) {
        let sql = if legacy_schema {
            // Older macOS schema omitting item_type, group_title, date_edited, date_retracted, associated_message_emoji, uti
            r#"
            CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT);
            CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, guid TEXT, chat_identifier TEXT, display_name TEXT, service_name TEXT);
            CREATE TABLE message (
                ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB,
                handle_id INTEGER, service TEXT, date INTEGER, is_from_me INTEGER,
                associated_message_guid TEXT, associated_message_type INTEGER
            );
            CREATE TABLE chat_handle_join (ROWID INTEGER PRIMARY KEY, chat_id INTEGER, handle_id INTEGER);
            CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, message_date INTEGER);
            CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, guid TEXT, filename TEXT, transfer_name TEXT, mime_type TEXT, total_bytes INTEGER);
            CREATE TABLE message_attachment_join (ROWID INTEGER PRIMARY KEY, message_id INTEGER, attachment_id INTEGER);

            INSERT INTO handle (ROWID, id) VALUES (1, '+15555550100');
            INSERT INTO chat (ROWID, guid, chat_identifier, display_name, service_name)
                VALUES (1, 'iMessage;-;+15555550100', '+15555550100', '', 'iMessage');
            INSERT INTO chat_handle_join (ROWID, chat_id, handle_id) VALUES (1, 1, 1);
            INSERT INTO message (ROWID, guid, text, attributedBody, handle_id, service, date, is_from_me, associated_message_guid, associated_message_type)
                VALUES (10, 'msg-1', 'Legacy hello', NULL, 1, 'iMessage', 725760000, 0, NULL, 0);
            INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (1, 10, 725760000);
            "#
        } else {
            // Modern macOS schema with nanoseconds, tapback add+remove, attachment, and attributedBody
            r#"
            CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT);
            CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, guid TEXT, chat_identifier TEXT, display_name TEXT, service_name TEXT);
            CREATE TABLE message (
                ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB,
                handle_id INTEGER, service TEXT, date INTEGER, is_from_me INTEGER,
                item_type INTEGER, group_title TEXT, group_action_type INTEGER,
                thread_originator_guid TEXT, reply_to_guid TEXT,
                date_edited INTEGER, date_retracted INTEGER,
                associated_message_guid TEXT, associated_message_type INTEGER, associated_message_emoji TEXT
            );
            CREATE TABLE chat_handle_join (ROWID INTEGER PRIMARY KEY, chat_id INTEGER, handle_id INTEGER);
            CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, message_date INTEGER);
            CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, guid TEXT, filename TEXT, transfer_name TEXT, mime_type TEXT, uti TEXT, total_bytes INTEGER);
            CREATE TABLE message_attachment_join (ROWID INTEGER PRIMARY KEY, message_id INTEGER, attachment_id INTEGER);

            INSERT INTO handle (ROWID, id) VALUES (1, '+15555550100'), (2, 'alex@example.com');
            INSERT INTO chat (ROWID, guid, chat_identifier, display_name, service_name)
                VALUES (1, 'any;-;+15555550100', '+15555550100', '', 'iMessage'),
                       (2, 'any;+;chat999', 'chat999', 'Weekend Trip', 'iMessage');
            INSERT INTO chat_handle_join (ROWID, chat_id, handle_id) VALUES (1, 1, 1), (2, 2, 1), (3, 2, 2);

            -- Message 10 (nanoseconds: 2024-01-01T00:00:00Z = 725760000000000000)
            INSERT INTO message (ROWID, guid, text, attributedBody, handle_id, service, date, is_from_me, item_type, associated_message_type)
                VALUES (10, 'msg-10', 'See you at dinner!', NULL, 1, 'iMessage', 725760000000000000, 0, 0, 0);
            -- Tapback 2000 (Loved) on msg-10, then 3000 (Removed Love) by same sender -> should cancel!
            INSERT INTO message (ROWID, guid, text, handle_id, service, date, is_from_me, item_type, associated_message_guid, associated_message_type)
                VALUES (11, 'tb-add', '', 2, 'iMessage', 725760001000000000, 0, 0, 'p:0/msg-10', 2000),
                       (12, 'tb-rem', '', 2, 'iMessage', 725760002000000000, 0, 0, 'p:0/msg-10', 3000),
                       (13, 'tb-keep', '', 1, 'iMessage', 725760003000000000, 1, 0, 'bp:msg-10', 2001);
            INSERT INTO chat_message_join (chat_id, message_id, message_date)
                VALUES (1, 10, 725760000000000000),
                       (1, 11, 725760001000000000),
                       (1, 12, 725760002000000000),
                       (1, 13, 725760003000000000);
            "#
        };
        let status = Command::new("/usr/bin/sqlite3")
            .arg(db_path)
            .arg(sql)
            .status()
            .expect("sqlite3 CLI must be available on macOS");
        assert!(status.success(), "sqlite3 fixture creation failed");
    }

    #[tokio::test]
    async fn queries_legacy_and_modern_chat_db_and_folds_tapbacks() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy_root = tmp.path().join("legacy");
        std::fs::create_dir_all(&legacy_root).unwrap();
        create_test_chat_db(&legacy_root.join("chat.db"), true);

        let legacy = MacMessages::new(
            Arc::new(SystemCommandRunner),
            legacy_root,
            tmp.path().join("outbox-legacy"),
        );
        let cancel = CancellationToken::new();
        let legacy_items = legacy
            .chat_items(&json!({"chatGuid": "iMessage;-;+15555550100"}), &cancel)
            .await
            .unwrap();
        assert_eq!(legacy_items["total"], 1);
        assert_eq!(legacy_items["items"][0]["body"]["text"], "Legacy hello");
        assert_eq!(legacy_items["items"][0]["date"], "2024-01-01T00:00:00.000Z");

        // Modern DB with tapbacks add+remove folding & search & activity
        let modern_root = tmp.path().join("modern");
        std::fs::create_dir_all(&modern_root).unwrap();
        create_test_chat_db(&modern_root.join("chat.db"), false);

        let modern = MacMessages::new(
            Arc::new(SystemCommandRunner),
            modern_root,
            tmp.path().join("outbox-modern"),
        );
        let chats = modern
            .find_chats(&json!({"displayName": "Weekend Trip"}), &cancel)
            .await
            .unwrap();
        assert_eq!(chats["total"], 1);
        assert_eq!(chats["chats"][0]["guid"], "any;+;chat999");

        let items = modern
            .chat_items(&json!({"chatGuid": "any;-;+15555550100"}), &cancel)
            .await
            .unwrap();
        assert_eq!(items["items"].as_array().unwrap().len(), 1);
        let tbs = items["items"][0]["tapbacks"].as_array().unwrap();
        assert_eq!(tbs.len(), 1, "Cancelled tapback 2000/3000 must fold out");
        assert_eq!(tbs[0]["type"], 2001);
        assert_eq!(tbs[0]["fromMe"], true);

        let searched = modern
            .search(&json!({"query": "dinner"}), &cancel)
            .await
            .unwrap();
        assert_eq!(searched["total"], 1);
        assert_eq!(searched["items"][0]["guid"], "msg-10");

        let act = modern
            .activity(&json!({"since": "2023-12-31T00:00:00Z"}), &cancel)
            .await
            .unwrap();
        assert_eq!(act["items"].as_array().unwrap().len(), 1);
        assert_eq!(act["items"][0]["count"], 1);
    }

    #[tokio::test]
    async fn fetch_attachment_blocks_path_escape_outside_attachments_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Messages");
        let att_dir = root.join("Attachments");
        std::fs::create_dir_all(&att_dir).unwrap();
        let outside = tmp.path().join("secret.txt");
        std::fs::write(&outside, b"top-secret").unwrap();
        let inside = att_dir.join("note.txt");
        std::fs::write(&inside, b"hello-attachment").unwrap();

        let sql = format!(
            "CREATE TABLE message (ROWID INTEGER PRIMARY KEY, guid TEXT); \
             CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, guid TEXT, filename TEXT, transfer_name TEXT, mime_type TEXT, total_bytes INTEGER); \
             CREATE TABLE message_attachment_join (ROWID INTEGER PRIMARY KEY, message_id INTEGER, attachment_id INTEGER); \
             INSERT INTO message VALUES (1, 'm-1'); \
             INSERT INTO attachment VALUES (1, 'a-bad', {}, 'secret.txt', 'text/plain', 10); \
             INSERT INTO attachment VALUES (2, 'a-ok', {}, 'note.txt', 'text/plain', 16); \
             INSERT INTO message_attachment_join VALUES (1, 1, 1), (2, 1, 2);",
            sql_text(&outside.to_string_lossy()),
            sql_text(&inside.to_string_lossy())
        );
        let status = Command::new("/usr/bin/sqlite3")
            .arg(root.join("chat.db"))
            .arg(sql)
            .status()
            .unwrap();
        assert!(status.success());

        let msgs = MacMessages::new(
            Arc::new(SystemCommandRunner),
            root,
            tmp.path().join("outbox"),
        );
        let cancel = CancellationToken::new();

        let err = msgs
            .fetch_attachment(
                &json!({"messageGuid": "m-1", "attachmentGuid": "a-bad"}),
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "attachment_outside_root");

        let ok = msgs
            .fetch_attachment(
                &json!({"messageGuid": "m-1", "attachmentGuid": "a-ok"}),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(ok["filename"], "note.txt");
        assert_eq!(ok["mime"], "text/plain");
        assert_eq!(
            B64.decode(ok["bytesBase64"].as_str().unwrap()).unwrap(),
            b"hello-attachment"
        );
    }
}
