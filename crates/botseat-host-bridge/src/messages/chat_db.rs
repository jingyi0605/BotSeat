//! Read-only macOS `~/Library/Messages/chat.db` query engine, attachment fetcher (with HEIC→JPEG
//! conversion), outbox lifecycle pruning, and AppleScript `argv` sender (`FP-093`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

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

use crate::messages::body::{
    APPLE_EPOCH_MS, iso_ms, message_body, message_date, message_ms_sql, wire_attachment,
};
use crate::messages::{
    DEFAULT_NATIVE_CMD_TIMEOUT, NativeCmdError, NativeCommandRunner, SystemCommandRunner, sql_text,
    sqlite_query_readonly,
};

const RESULT_CHAR_BUDGET: usize = 64_000;
const SEARCH_BATCH_SIZE: usize = 1_000;
const MAX_SEARCH_SCAN_ROWS: usize = 50_000;
const OUTBOX_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

const REACTION_FILTER_SQL: &str = "(COALESCE(msg.associated_message_type, 0) >= 2000 AND COALESCE(msg.associated_message_type, 0) <= 3999)";
const CHAT_MEMBER_LIST_SQL: &str = "(SELECT json_group_array(member_id) FROM (SELECT hdl.id AS member_id FROM chat_handle_join chj INNER JOIN handle hdl ON hdl.ROWID = chj.handle_id WHERE chj.chat_id = ch.ROWID ORDER BY chj.ROWID ASC))";
const MSG_CHAT_JOIN_SQL: &str = "FROM message msg INNER JOIN chat_message_join link ON link.message_id = msg.ROWID INNER JOIN chat ch ON ch.ROWID = link.chat_id";

/// BotSeat-authored AppleScript handler for Messages.app delivery.
/// Accepts positional `argv`: `[msgText, targetAddr, modeFlag, serviceChoice, ...filePaths]`.
/// Destination resolution and message sending run in separate `try` blocks:
/// - Phase 1 (resolution): `participant` + `auto` falls back to SMS ONLY for phone-number-like
///   recipients (never emails) and ONLY when iMessage resolution fails because the recipient is
///   not on iMessage (e.g. `-1728` / not registered). Explicit `"iMessage"` never falls back.
/// - Phase 2 (send): once `send` is invoked, NEVER falls back to SMS; any non-`-1743` error
///   returns `"partial"` (when at least one item was sent) or `"send_uncertain"` so the caller
///   settles on the ambiguous/unknown path without risking duplicate delivery.
const BOTSEAT_SEND_APPLESCRIPT: &str = r#"on resolveDestination(modeFlag, addrStr, svcChoice)
	tell application "Messages"
		if modeFlag is "chat" then
			return chat id addrStr
		end if
		if svcChoice is "SMS" then
			set chosenSvc to first service whose service type is SMS
		else
			set chosenSvc to first service whose service type is iMessage
		end if
		return buddy addrStr of chosenSvc
	end tell
end resolveDestination

on deliverEntry(entryVal, destTarget)
	tell application "Messages"
		send entryVal to destTarget
	end tell
end deliverEntry

on isPhoneRecipient(addrStr)
	if addrStr contains "@" then
		return false
	end if
	if (length of addrStr) is 0 then
		return false
	end if
	set firstChar to character 1 of addrStr
	return (firstChar is "+") or (firstChar is in "0123456789")
end isPhoneRecipient

on isNotOnIMessageError(errMsg, errCode)
	if errCode is -1728 then
		return true
	end if
	set msgText to errMsg as text
	return (msgText contains "not registered") or (msgText contains "Can't get buddy") or (msgText contains "Can’t get buddy") or (msgText contains "Can't get participant") or (msgText contains "Can’t get participant")
end isNotOnIMessageError

on run argv
	set msgText to item 1 of argv
	set addrStr to item 2 of argv
	set modeFlag to item 3 of argv
	set svcChoice to item 4 of argv

	set outboundQueue to {}
	if msgText is not "" then
		copy msgText to the end of outboundQueue
	end if
	set argCount to count of argv
	if argCount > 4 then
		repeat with argPos from 5 to argCount
			set fileAlias to (POSIX file (item argPos of argv)) as alias
			copy fileAlias to the end of outboundQueue
		end repeat
	end if

	set destTarget to missing value
	try
		set destTarget to my resolveDestination(modeFlag, addrStr, svcChoice)
	on error errMsg number errCode
		if errCode is -1743 then
			return "automation_denied"
		end if
		set allowSmsFallback to (modeFlag is "participant") and (svcChoice is "auto") and (my isPhoneRecipient(addrStr)) and (my isNotOnIMessageError(errMsg, errCode))
		if allowSmsFallback then
			try
				set destTarget to my resolveDestination("participant", addrStr, "SMS")
			on error smsErrMsg number smsErrCode
				if smsErrCode is -1743 then
					return "automation_denied"
				end if
				error smsErrMsg number smsErrCode
			end try
		else
			error errMsg number errCode
		end if
	end try

	set deliveredCount to 0
	try
		repeat with entryRef in outboundQueue
			set entryVal to contents of entryRef
			my deliverEntry(entryVal, destTarget)
			set deliveredCount to deliveredCount + 1
		end repeat
	on error errMsg number errCode
		if deliveredCount > 0 then
			return "partial"
		end if
		if errCode is -1743 then
			return "automation_denied"
		end if
		return "send_uncertain"
	end try
	return "submitted"
end run"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateScale {
    Nanoseconds,
    Seconds,
    Mixed,
}

#[derive(Debug, Clone)]
struct ChatDbSchema {
    message_cols: BTreeSet<String>,
    attachment_cols: BTreeSet<String>,
    date_scale: DateScale,
}

#[derive(Debug, Clone)]
enum SearchBatchCursor {
    ExternalMs { ms: i64, id: i64 },
    ExactRaw { raw_date: i64, id: i64 },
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

/// Remove staged `send-*` outbox directories older than `max_age` (best-effort, non-recursive outside `send-*`).
pub fn prune_stale_outbox_dirs(outbox: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(outbox) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("send-") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if let Ok(elapsed) = now.duration_since(modified)
            && elapsed >= max_age
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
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
        prune_stale_outbox_dirs(&outbox, OUTBOX_MAX_AGE);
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
            Arc::new(SystemCommandRunner::default()),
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
                "SELECT 'message' AS section_name, name AS col_name FROM pragma_table_info('message') \
                 UNION ALL \
                 SELECT 'attachment' AS section_name, name AS col_name FROM pragma_table_info('attachment') \
                 UNION ALL \
                 SELECT 'date_scale' AS section_name, \
                   CASE \
                     WHEN EXISTS(SELECT 1 FROM message WHERE date > 1000000000000) \
                      AND EXISTS(SELECT 1 FROM message WHERE date <> 0 AND date <= 1000000000000) THEN 'mixed' \
                     WHEN EXISTS(SELECT 1 FROM message WHERE date <> 0 AND date <= 1000000000000) THEN 'seconds' \
                     ELSE 'nanoseconds' \
                   END AS col_name",
                cancel,
            )
            .await?;
        let mut message_cols = BTreeSet::new();
        let mut attachment_cols = BTreeSet::new();
        let mut date_scale = DateScale::Nanoseconds;
        for row in rows {
            let section = row
                .get("section_name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let col = row.get("col_name").and_then(Value::as_str).unwrap_or("");
            match section {
                "message" => {
                    message_cols.insert(col.to_owned());
                }
                "attachment" => {
                    attachment_cols.insert(col.to_owned());
                }
                "date_scale" => {
                    date_scale = match col {
                        "seconds" => DateScale::Seconds,
                        "mixed" => DateScale::Mixed,
                        _ => DateScale::Nanoseconds,
                    };
                }
                _ => {}
            }
        }
        let schema = ChatDbSchema {
            message_cols,
            attachment_cols,
            date_scale,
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
        let mut predicates = vec!["1 = 1".to_owned()];

        if let Some(dn_val) = args.get("displayName").filter(|v| !v.is_null()) {
            let dn = require_str(dn_val, "displayName")?;
            predicates.push(format!("COALESCE(ch.display_name, '') = {}", sql_text(dn)));
        }
        if let Some(h_val) = args.get("handle").filter(|v| !v.is_null()) {
            let handle = require_str(h_val, "handle")?;
            let esc = sql_text(handle);
            predicates.push(format!(
                "(ch.chat_identifier = {esc} OR EXISTS (SELECT 1 FROM chat_handle_join chj INNER JOIN handle hdl ON hdl.ROWID = chj.handle_id WHERE chj.chat_id = ch.ROWID AND hdl.id = {esc}))"
            ));
        }

        let recent_ms = message_ms_sql("latest.max_date");
        let sql = format!(
            "SELECT COUNT(*) OVER() AS total_rows, ch.ROWID AS chat_rowid, ch.guid AS chat_guid, \
             ch.chat_identifier AS chat_ident, ch.display_name AS chat_title, ch.service_name AS svc_name, \
             {CHAT_MEMBER_LIST_SQL} AS members_json, latest.max_date AS latest_date \
             FROM chat ch \
             LEFT JOIN (SELECT chat_id, CAST(MAX(message_date) AS TEXT) AS max_date FROM chat_message_join GROUP BY chat_id) latest \
               ON latest.chat_id = ch.ROWID \
             WHERE {} \
             ORDER BY ({recent_ms} = 0) ASC, {recent_ms} DESC, ch.ROWID ASC \
             LIMIT {}",
            predicates.join(" AND "),
            limit + 1
        );
        let rows = self.query(&sql, cancel).await?;
        let total = rows
            .first()
            .and_then(|r| val_i64(r.get("total_rows")))
            .unwrap_or(0);

        let mut chats = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "id".to_owned(),
                json!(val_i64(row.get("chat_rowid")).unwrap_or(0)),
            );
            obj.insert("guid".to_owned(), json!(val_str(row.get("chat_guid"))));
            obj.insert(
                "identifier".to_owned(),
                json!(val_str(row.get("chat_ident"))),
            );
            if let Some(dn) = row
                .get("chat_title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj.insert("displayName".to_owned(), json!(dn));
            }
            obj.insert("service".to_owned(), json!(val_str(row.get("svc_name"))));
            obj.insert(
                "handles".to_owned(),
                parse_json_array(row.get("members_json")),
            );
            if let Some(ld) = message_date(row.get("latest_date")) {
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
        let upper_bound_sql = match args.get("until").filter(|v| !v.is_null()) {
            Some(u_val) => {
                let until_ms = iso_ms(Some(u_val), "until")?;
                let until_sec = (until_ms as f64) / 1000.0 - 978_307_200.0;
                if until_sec <= since_sec {
                    return Err(CoreError::validation(
                        "invalid_time_window",
                        "End timestamp 'until' must be later than 'since'.",
                    ));
                }
                format!(" AND norm_secs < {until_sec}")
            }
            None => String::new(),
        };

        let schema = self.schema(cancel).await?;
        let regular_msg_guard = if schema.message_cols.contains("item_type") {
            "COALESCE(msg.item_type, 0) = 0"
        } else {
            "1 = 1"
        };

        let sql = format!(
            "SELECT stats.chat_guid AS chatGuid, stats.msg_count AS count, \
             ch.display_name AS displayName, {CHAT_MEMBER_LIST_SQL} AS handles \
             FROM ( \
               SELECT chat_guid, COUNT(*) AS msg_count, MAX(norm_secs) AS last_sec \
               FROM ( \
                 SELECT ch.guid AS chat_guid, \
                        CASE WHEN msg.date > 1e12 THEN msg.date / 1e9 ELSE msg.date END AS norm_secs \
                 {MSG_CHAT_JOIN_SQL} \
                 WHERE NOT {REACTION_FILTER_SQL} AND {regular_msg_guard} \
               ) windowed \
               WHERE norm_secs >= {since_sec}{upper_bound_sql} \
               GROUP BY chat_guid \
             ) stats \
             LEFT JOIN chat ch ON ch.guid = stats.chat_guid \
             ORDER BY stats.last_sec DESC"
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
            Some(v) => format!("ch.guid = {}", sql_text(require_str(v, "chatGuid")?)),
            None => "1 = 1".to_owned(),
        };
        let ts_ms_expr = message_ms_sql("msg.date");
        let cursor_clause = match &before {
            Some(c) => format!(
                " AND ({ts_ms_expr} < {} OR ({ts_ms_expr} = {} AND msg.ROWID < {}))",
                c.ms, c.ms, c.id
            ),
            None => String::new(),
        };
        let sql = format!(
            "SELECT (SELECT COUNT(*) {MSG_CHAT_JOIN_SQL} WHERE {scope} AND NOT {REACTION_FILTER_SQL}) AS total_rows, \
             msg.ROWID AS msg_id, link.chat_id AS chat_id \
             {MSG_CHAT_JOIN_SQL} \
             WHERE {scope} AND NOT {REACTION_FILTER_SQL}{cursor_clause} \
             ORDER BY {ts_ms_expr} DESC, msg.ROWID DESC \
             LIMIT {}",
            limit + 1
        );
        let rows = self.query(&sql, cancel).await?;
        let total = if let Some(first) = rows.first() {
            val_i64(first.get("total_rows")).unwrap_or(0)
        } else {
            let cnt_sql = format!(
                "SELECT COUNT(*) AS total_rows {MSG_CHAT_JOIN_SQL} WHERE {scope} AND NOT {REACTION_FILTER_SQL}"
            );
            self.query(&cnt_sql, cancel)
                .await?
                .first()
                .and_then(|r| val_i64(r.get("total_rows")))
                .unwrap_or(0)
        };
        let keys: Vec<(i64, i64)> = rows
            .iter()
            .filter_map(|r| Some((val_i64(r.get("msg_id"))?, val_i64(r.get("chat_id"))?)))
            .collect();
        let (items, cause) = self.build_page(&keys, limit, &scope, cancel).await?;
        Ok(build_paged_envelope("items", items, cause, total))
    }

    /// Bounded paged full-text search across `chat.db`.
    /// Scans descending indexed `(msg.date, msg.ROWID)` pages in bounded batches (`SEARCH_BATCH_SIZE`)
    /// with sargable cursor cutoffs (avoiding full-table scans and temp B-tree sorts on uniform
    /// nanosecond or legacy-second databases), decodes `attributedBody` in Rust, and terminates
    /// immediately once `limit + 1` matches are gathered (or `MAX_SEARCH_SCAN_ROWS` rows have been examined).
    pub async fn search(
        &self,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        self.search_with_bounds(args, MAX_SEARCH_SCAN_ROWS, SEARCH_BATCH_SIZE, cancel)
            .await
    }

    pub(crate) async fn search_with_bounds(
        &self,
        args: &Value,
        max_scan_rows: usize,
        batch_size: usize,
        cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        let limit = clamped_limit(args.get("limit"), 25, 100)?;
        let mut cursor = parse_cursor(args.get("before"))?
            .map(|c| SearchBatchCursor::ExternalMs { ms: c.ms, id: c.id });
        let query_str = require_str(args.get("query").unwrap_or(&Value::Null), "query")?;
        let needle = query_str.to_lowercase();
        let schema = self.schema(cancel).await?;
        let effective_batch = batch_size.max(1);

        let mut matched_keys: Vec<(i64, i64)> = Vec::new();
        let mut scanned_rows: usize = 0;
        let mut hit_scan_ceiling = false;
        let mut last_scanned_cursor: Option<(String, i64)> = None;

        loop {
            if cancel.is_cancelled() {
                return Err(CoreError::conflict(
                    "cancelled",
                    "Message search cancelled.",
                ));
            }
            let remaining_budget = max_scan_rows.saturating_sub(scanned_rows);
            if remaining_budget == 0 {
                hit_scan_ceiling = true;
                break;
            }
            let fetch_limit = effective_batch.min(remaining_budget);
            let sql = build_search_batch_sql(&schema, cursor.as_ref(), fetch_limit);
            let rows = self.query(&sql, cancel).await?;
            if rows.is_empty() {
                break;
            }

            let mut exhausted_matches = false;
            for row in &rows {
                scanned_rows += 1;
                if let (Some(ms), Some(id)) =
                    (val_i64(row.get("ts_ms")), val_i64(row.get("msg_id")))
                {
                    let date_iso = message_date(row.get("raw_date"))
                        .or_else(|| {
                            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
                                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
                        })
                        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned());
                    cursor = match (schema.date_scale, val_i64(row.get("raw_date"))) {
                        (DateScale::Nanoseconds | DateScale::Seconds, Some(raw_date)) => {
                            Some(SearchBatchCursor::ExactRaw { raw_date, id })
                        }
                        _ => Some(SearchBatchCursor::ExternalMs { ms, id }),
                    };
                    last_scanned_cursor = Some((date_iso, id));
                }

                let decoded = message_body(
                    row.get("plain_text").and_then(Value::as_str),
                    row.get("body_hex").and_then(Value::as_str),
                );
                if decoded.text.to_lowercase().contains(&needle)
                    && let (Some(mid), Some(cid)) =
                        (val_i64(row.get("msg_id")), val_i64(row.get("chat_id")))
                {
                    matched_keys.push((mid, cid));
                    if matched_keys.len() > limit {
                        exhausted_matches = true;
                        break;
                    }
                }
            }

            if exhausted_matches {
                break;
            }
            if rows.len() < fetch_limit {
                break;
            }
            if scanned_rows >= max_scan_rows {
                hit_scan_ceiling = true;
                break;
            }
        }

        let matched_total = matched_keys.len().min(limit) as i64;
        let (items, cause) = self
            .build_page(&matched_keys, limit, "1 = 1", cancel)
            .await?;

        if cause.is_none() && hit_scan_ceiling {
            let mut out = json!({
                "kind": "search",
                "items": items,
                "total": matched_total,
                "people": {},
                "truncated": "scan",
            });
            if let Some((scan_date, scan_id)) = last_scanned_cursor {
                out["nextBefore"] = json!({
                    "date": scan_date,
                    "id": scan_id,
                });
            }
            return Ok(out);
        }

        Ok(build_paged_envelope("search", items, cause, matched_total))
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
            "SELECT att.filename AS file_path, att.mime_type AS mime_type, \
             att.transfer_name AS transfer_name, att.total_bytes AS total_bytes \
             FROM attachment att \
             INNER JOIN message_attachment_join maj ON maj.attachment_id = att.ROWID \
             INNER JOIN message msg ON msg.ROWID = maj.message_id \
             WHERE msg.guid = {} AND att.guid = {} \
             LIMIT 1",
            sql_text(message_guid),
            sql_text(attachment_guid)
        );
        let rows = self.query(&sql, cancel).await?;
        let Some(item) = rows.first() else {
            return Err(CoreError::not_found(
                "attachment_unavailable",
                "Attachment record was not found or has not been downloaded locally.",
            ));
        };
        let Some(raw_filename) = item
            .get("file_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(CoreError::not_found(
                "attachment_unavailable",
                "Attachment file path is missing or not downloaded on this Mac.",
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
                "Attachment file could not be located on this Mac.",
            )
        })?;
        let allowed_root = tokio::fs::canonicalize(self.root.join("Attachments"))
            .await
            .map_err(|_| {
                CoreError::forbidden(
                    "attachment_outside_root",
                    "Attachment path resolves outside the Messages Attachments folder.",
                )
            })?;
        if !real_path.starts_with(&allowed_root) || real_path == allowed_root {
            return Err(CoreError::forbidden(
                "attachment_outside_root",
                "Attachment path resolves outside the Messages Attachments folder.",
            ));
        }

        let meta = tokio::fs::metadata(&real_path).await.map_err(|_| {
            CoreError::not_found(
                "attachment_unavailable",
                "Attachment file metadata could not be read.",
            )
        })?;
        if !meta.is_file() || meta.len() > MESSAGES_ATTACHMENT_MAX_BYTES as u64 {
            return Err(CoreError::validation(
                "attachment_too_large",
                "Only regular files up to 100 MiB can be fetched as attachments.",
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
            let tmp_dir = tempfile::tempdir().map_err(|_| {
                CoreError::unavailable(
                    "tempdir_failed",
                    "Could not create temporary directory for image conversion.",
                )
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
            let jpg_bytes = tokio::fs::read(&target).await.map_err(|_| {
                CoreError::unavailable(
                    "attachment_read_failed",
                    "Could not read converted JPEG attachment.",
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

        let bytes = tokio::fs::read(&real_path).await.map_err(|_| {
            CoreError::unavailable("attachment_read_failed", "Could not read attachment file.")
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
        // Reclaim outbox staging directories older than 24 hours on every send.
        prune_stale_outbox_dirs(&self.outbox, OUTBOX_MAX_AGE);

        let attachments = validate_messages_send_files(args.get("attachments"))
            .map_err(|e| NativeCmdError::new(e.code(), e.message()))?;
        let send = validate_message_send(args, !attachments.is_empty())
            .map_err(|e| NativeCmdError::new(e.code(), e.message()))?;
        if send.attachment_paths.is_some() {
            return Err(NativeCmdError::new(
                "imessage_send_invalid",
                "Sandbox attachment paths must be pre-staged before delivery to the Mac.",
            ));
        }

        if let Some(ref chat_id) = send.chat_id {
            let rows = self
                .query(
                    &format!(
                        "SELECT guid FROM chat WHERE guid = {} LIMIT 1",
                        sql_text(chat_id)
                    ),
                    cancel,
                )
                .await
                .map_err(|e| NativeCmdError::new(e.code(), e.message()))?;
            if rows.is_empty() {
                return Err(NativeCmdError::new(
                    "chat_not_found",
                    "Target conversation GUID was not found in Messages.",
                ));
            }
        }

        let previous_id: Option<i64> = self
            .query(
                "SELECT COALESCE(MAX(ROWID), 0) AS max_id FROM message",
                cancel,
            )
            .await
            .ok()
            .and_then(|rows| rows.first().and_then(|r| val_i64(r.get("max_id"))));

        // Stage attachments inside private outbox under ~/Pictures/.botseat-messages-outbox
        // because macOS imagent reads file aliases asynchronously after AppleScript returns.
        let mut staged_dir: Option<PathBuf> = None;
        let mut staged_paths: Vec<String> = Vec::new();
        let mut staged_meta: Vec<Value> = Vec::new();

        if !attachments.is_empty() {
            tokio::fs::create_dir_all(&self.outbox).await.map_err(|_| {
                NativeCmdError::new("outbox_failed", "Could not prepare Messages outbox folder.")
            })?;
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
            tokio::fs::create_dir_all(&dir).await.map_err(|_| {
                NativeCmdError::new(
                    "outbox_failed",
                    "Could not create staged attachment directory.",
                )
            })?;
            staged_dir = Some(dir.clone());

            for (idx, file) in attachments.iter().enumerate() {
                let bytes = B64.decode(&file.bytes_base64).map_err(|_| {
                    NativeCmdError::new(
                        "imessage_send_invalid",
                        "Attachment payload is not valid base64.",
                    )
                })?;
                let parent = dir.join(idx.to_string());
                tokio::fs::create_dir_all(&parent).await.map_err(|_| {
                    NativeCmdError::new("outbox_failed", "Could not create staged file slot.")
                })?;
                let path = parent.join(&file.file_name);
                tokio::fs::write(&path, &bytes).await.map_err(|_| {
                    NativeCmdError::new("outbox_failed", "Could not write staged attachment file.")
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
            return Err(NativeCmdError::new(
                "send_cancelled_before_dispatch",
                "Delivery was cancelled prior to contacting Messages.app.",
            ));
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
            BOTSEAT_SEND_APPLESCRIPT.to_owned(),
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
                if err.code == "automation_denied" {
                    if let Some(dir) = staged_dir {
                        let _ = tokio::fs::remove_dir_all(dir).await;
                    }
                    return Err(err);
                }
                if !attachments.is_empty()
                    || err.code == "native_command_timeout"
                    || err.code == "cancelled"
                {
                    return Err(NativeCmdError::new(
                        "send_uncertain",
                        "Delivery state could not be confirmed after contacting Messages.app; verify the conversation before retrying.",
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
                "macOS Automation access to Messages was refused (-1743).",
            ));
        }

        if submitted != "submitted" {
            return Err(NativeCmdError::new(
                "send_uncertain",
                "Delivery state could not be confirmed after contacting Messages.app; verify the conversation before retrying.",
            ));
        }

        let mut verified = false;
        if let Some(prev_id) = previous_id
            && attachments.is_empty()
        {
            let target_filter = if let Some(ref chat_id) = send.chat_id {
                format!(
                    "EXISTS (SELECT 1 FROM chat_message_join cm INNER JOIN chat c ON c.ROWID = cm.chat_id WHERE cm.message_id = msg.ROWID AND c.guid = {})",
                    sql_text(chat_id)
                )
            } else {
                format!(
                    "EXISTS (SELECT 1 FROM chat_message_join cm INNER JOIN chat_handle_join chj ON chj.chat_id = cm.chat_id INNER JOIN handle hdl ON hdl.ROWID = chj.handle_id WHERE cm.message_id = msg.ROWID AND hdl.id = {})",
                    sql_text(send.to.as_deref().unwrap_or(""))
                )
            };
            let verify_sql = format!(
                "SELECT msg.guid AS msg_guid, msg.text AS plain_text, hex(msg.attributedBody) AS body_hex \
                 FROM message msg \
                 WHERE msg.ROWID > {prev_id} AND msg.is_from_me = 1 AND {target_filter} \
                 ORDER BY msg.ROWID DESC LIMIT 25"
            );
            if let Ok(rows) = self.query(&verify_sql, cancel).await {
                verified = rows.iter().any(|r| {
                    message_body(
                        r.get("plain_text").and_then(Value::as_str),
                        r.get("body_hex").and_then(Value::as_str),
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
        let attachment_order = if tapback_scope == "1 = 1" {
            "maj.ROWID"
        } else {
            "maj.attachment_id"
        };
        let schema = self.schema(cancel).await?;
        let opt_col = |name: &str| {
            if schema.message_cols.contains(name) {
                format!("msg.{name}")
            } else {
                "NULL".to_owned()
            }
        };
        let opt_date = |name: &str| {
            if schema.message_cols.contains(name) {
                format!("CAST(msg.{name} AS TEXT)")
            } else {
                "NULL".to_owned()
            }
        };
        let uti_expr = if schema.attachment_cols.contains("uti") {
            "att_inner.uti"
        } else {
            "NULL"
        };
        let tuple_list = keys
            .iter()
            .map(|(id, cid)| format!("({id}, {cid})"))
            .collect::<Vec<_>>()
            .join(", ");

        let sql = format!(
            "SELECT msg.ROWID AS msg_id, link.chat_id AS chat_id, msg.guid AS msg_guid, \
             ch.guid AS chat_guid, msg.text AS plain_text, hex(msg.attributedBody) AS body_hex, \
             hdl.id AS sender_handle, msg.service AS svc_name, CAST(msg.date AS TEXT) AS raw_date, \
             msg.is_from_me AS from_me, {} AS item_type, {} AS group_title, {} AS group_action_type, \
             {} AS thread_originator_guid, {} AS reply_to_guid, {} AS date_edited, {} AS date_retracted, \
             (SELECT json_group_array(json_object('id', att_inner.ROWID, 'guid', att_inner.guid, \
               'filename', att_inner.filename, 'transferName', att_inner.transfer_name, \
               'mime', att_inner.mime_type, 'uti', {uti_expr}, 'totalBytes', att_inner.total_bytes)) \
              FROM (SELECT a.*, maj.ROWID AS join_seq FROM message_attachment_join maj \
                    INNER JOIN attachment a ON a.ROWID = maj.attachment_id \
                    WHERE maj.message_id = msg.ROWID ORDER BY {attachment_order} ASC) att_inner) AS attachments_json \
             {MSG_CHAT_JOIN_SQL} \
             LEFT JOIN handle hdl ON hdl.ROWID = msg.handle_id \
             WHERE (msg.ROWID, link.chat_id) IN (VALUES {tuple_list})",
            opt_col("item_type"),
            opt_col("group_title"),
            opt_col("group_action_type"),
            opt_col("thread_originator_guid"),
            opt_col("reply_to_guid"),
            opt_date("date_edited"),
            opt_date("date_retracted"),
        );

        let rows = self.query(&sql, cancel).await?;
        let mut by_key: BTreeMap<(i64, i64), Value> = BTreeMap::new();
        for row in rows {
            if let (Some(id), Some(cid)) = (val_i64(row.get("msg_id")), val_i64(row.get("chat_id")))
            {
                by_key.insert((id, cid), row);
            }
        }
        let ordered: Vec<Value> = keys.iter().filter_map(|k| by_key.get(k).cloned()).collect();

        let msg_guids: Vec<String> = ordered
            .iter()
            .filter(|r| val_i64(r.get("item_type")).unwrap_or(0) == 0)
            .filter_map(|r| r.get("msg_guid").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let tapbacks = self
            .load_tapbacks(&msg_guids, tapback_scope, &schema, cancel)
            .await?;

        let mut items = Vec::with_capacity(ordered.len());
        for row in &ordered {
            let date = message_date(row.get("raw_date"))
                .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned());
            let item_type = val_i64(row.get("item_type")).unwrap_or(0);
            let handle = row
                .get("sender_handle")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());

            if item_type != 0 {
                let mut ev = serde_json::Map::new();
                ev.insert("kind".to_owned(), json!("event"));
                ev.insert(
                    "id".to_owned(),
                    json!(val_i64(row.get("msg_id")).unwrap_or(0)),
                );
                ev.insert("guid".to_owned(), json!(val_str(row.get("msg_guid"))));
                ev.insert("chatGuid".to_owned(), json!(val_str(row.get("chat_guid"))));
                ev.insert("date".to_owned(), json!(date));
                ev.insert("itemType".to_owned(), json!(item_type));
                if let Some(gat) = val_i64(row.get("group_action_type")) {
                    ev.insert("groupActionType".to_owned(), json!(gat));
                }
                if let Some(gt) = row
                    .get("group_title")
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

            let guid = val_str(row.get("msg_guid"));
            let body = message_body(
                row.get("plain_text").and_then(Value::as_str),
                row.get("body_hex").and_then(Value::as_str),
            );
            let raw_atts = parse_json_array(row.get("attachments_json"));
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
            msg.insert(
                "id".to_owned(),
                json!(val_i64(row.get("msg_id")).unwrap_or(0)),
            );
            msg.insert("guid".to_owned(), json!(guid));
            msg.insert("chatGuid".to_owned(), json!(val_str(row.get("chat_guid"))));
            msg.insert("date".to_owned(), json!(date));
            msg.insert(
                "fromMe".to_owned(),
                json!(val_i64(row.get("from_me")).unwrap_or(0) == 1),
            );
            msg.insert("service".to_owned(), json!(val_str(row.get("svc_name"))));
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
                .get("reply_to_guid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.insert("replyToGuid".to_owned(), json!(rt));
            }
            if let Some(to) = row
                .get("thread_originator_guid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.insert("threadOriginatorGuid".to_owned(), json!(to));
            }
            if let Some(ed) = message_date(row.get("date_edited")) {
                msg.insert("edited".to_owned(), json!({ "date": ed }));
            }
            if let Some(un) = message_date(row.get("date_retracted")) {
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
        let emoji_expr = if schema.message_cols.contains("associated_message_emoji") {
            "msg.associated_message_emoji"
        } else {
            "NULL"
        };
        let target_guid_expr = "CASE \
            WHEN instr(msg.associated_message_guid, '/') > 0 THEN substr(msg.associated_message_guid, instr(msg.associated_message_guid, '/') + 1) \
            WHEN substr(msg.associated_message_guid, 1, 3) = 'bp:' THEN substr(msg.associated_message_guid, 4) \
            ELSE msg.associated_message_guid END";
        let guid_list = guids
            .iter()
            .map(|g| sql_text(g))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {target_guid_expr} AS target_guid, msg.associated_message_type AS tb_type, \
             msg.is_from_me AS from_me, CAST(msg.date AS TEXT) AS raw_date, {emoji_expr} AS tb_emoji, \
             hdl.id AS sender_handle \
             {MSG_CHAT_JOIN_SQL} \
             LEFT JOIN handle hdl ON hdl.ROWID = msg.handle_id \
             WHERE msg.associated_message_guid IS NOT NULL AND {REACTION_FILTER_SQL} AND {scope} \
               AND {target_guid_expr} IN ({guid_list}) \
             ORDER BY msg.date ASC, msg.ROWID ASC"
        );
        let rows = self.query(&sql, cancel).await?;
        for row in rows {
            let target = val_str(row.get("target_guid"));
            if target.is_empty() {
                continue;
            }
            let tb_type = val_i64(row.get("tb_type")).unwrap_or(0);
            let from_me = val_i64(row.get("from_me")).unwrap_or(0) == 1;
            let emoji = row
                .get("tb_emoji")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let handle = row
                .get("sender_handle")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let list = folded.entry(target).or_default();
            if tb_type < 3000 {
                list.push(TapbackRecord {
                    tapback_type: tb_type,
                    from_me,
                    date: message_date(row.get("raw_date"))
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

fn build_search_batch_sql(
    schema: &ChatDbSchema,
    cursor: Option<&SearchBatchCursor>,
    fetch_limit: usize,
) -> String {
    let regular_msg_guard = if schema.message_cols.contains("item_type") {
        "COALESCE(msg.item_type, 0) = 0"
    } else {
        "1 = 1"
    };
    let ts_ms_expr = message_ms_sql("msg.date");

    let (cursor_clause, order_clause) = match schema.date_scale {
        DateScale::Nanoseconds => {
            let clause = match cursor {
                None => String::new(),
                Some(SearchBatchCursor::ExactRaw { raw_date, id }) => {
                    format!(" AND (msg.date, msg.ROWID) < ({raw_date}, {id})")
                }
                Some(SearchBatchCursor::ExternalMs { ms, id }) => {
                    let delta_ms = ms.saturating_sub(APPLE_EPOCH_MS);
                    if delta_ms >= 0 {
                        let ns_start = delta_ms.saturating_mul(1_000_000);
                        let ns_end = ns_start.saturating_add(999_999);
                        format!(
                            " AND msg.date <= {ns_end} AND (msg.date < {ns_start} OR msg.ROWID < {id})"
                        )
                    } else {
                        " AND msg.date < 0".to_owned()
                    }
                }
            };
            (clause, "msg.date DESC, msg.ROWID DESC".to_owned())
        }
        DateScale::Seconds => {
            let clause = match cursor {
                None => String::new(),
                Some(SearchBatchCursor::ExactRaw { raw_date, id }) => {
                    format!(" AND (msg.date, msg.ROWID) < ({raw_date}, {id})")
                }
                Some(SearchBatchCursor::ExternalMs { ms, id }) => {
                    let delta_ms = ms.saturating_sub(APPLE_EPOCH_MS);
                    let sec_floor = delta_ms.div_euclid(1_000);
                    if delta_ms.rem_euclid(1_000) == 0 {
                        format!(" AND (msg.date, msg.ROWID) < ({sec_floor}, {id})")
                    } else {
                        format!(" AND msg.date <= {sec_floor}")
                    }
                }
            };
            (clause, "msg.date DESC, msg.ROWID DESC".to_owned())
        }
        DateScale::Mixed => {
            let clause = match cursor {
                None => String::new(),
                Some(SearchBatchCursor::ExternalMs { ms, id }) => format!(
                    " AND ({ts_ms_expr} < {ms} OR ({ts_ms_expr} = {ms} AND msg.ROWID < {id}))"
                ),
                Some(SearchBatchCursor::ExactRaw { raw_date, id }) => {
                    let ms = crate::messages::body::message_ms(Some(&json!(raw_date))).unwrap_or(0);
                    format!(
                        " AND ({ts_ms_expr} < {ms} OR ({ts_ms_expr} = {ms} AND msg.ROWID < {id}))"
                    )
                }
            };
            (clause, format!("{ts_ms_expr} DESC, msg.ROWID DESC"))
        }
    };

    format!(
        "SELECT msg.ROWID AS msg_id, link.chat_id AS chat_id, {ts_ms_expr} AS ts_ms, \
         CAST(msg.date AS TEXT) AS raw_date, msg.text AS plain_text, hex(msg.attributedBody) AS body_hex \
         FROM message msg \
         CROSS JOIN chat_message_join link ON link.message_id = msg.ROWID \
         INNER JOIN chat ch ON ch.ROWID = link.chat_id \
         WHERE NOT {REACTION_FILTER_SQL} AND {regular_msg_guard}{cursor_clause} \
         ORDER BY {order_clause} \
         LIMIT {fetch_limit}"
    )
}

fn require_str<'a>(val: &'a Value, key: &str) -> Result<&'a str, CoreError> {
    let Some(s) = val.as_str() else {
        return Err(CoreError::validation(
            "invalid_arguments",
            format!("Expected '{key}' to be a non-empty UTF-8 string (max 16000 bytes)."),
        ));
    };
    if s.trim().is_empty() || s.len() > 16_000 {
        return Err(CoreError::validation(
            "invalid_arguments",
            format!("Expected '{key}' to be a non-empty UTF-8 string (max 16000 bytes)."),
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
                    "Parameter 'limit' must be a positive integer.",
                ));
            };
            Ok((i.max(1) as usize).min(max_val))
        }
        Some(_) => Err(CoreError::validation(
            "invalid_arguments",
            "Parameter 'limit' must be a positive integer.",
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
            "Paging cursor must be an object with 'date' and 'id'.",
        ));
    };
    let Some(id) = obj.get("id").and_then(Value::as_i64) else {
        return Err(CoreError::validation(
            "invalid_cursor",
            "Paging cursor 'id' must be an integer.",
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
    use crate::messages::sanitize_command_failure;
    use std::process::Command;

    fn create_test_chat_db(db_path: &Path, legacy_schema: bool) {
        let sql = if legacy_schema {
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

            INSERT INTO message (ROWID, guid, text, attributedBody, handle_id, service, date, is_from_me, item_type, associated_message_type)
                VALUES (10, 'msg-10', 'See you at dinner!', NULL, 1, 'iMessage', 725760000000000000, 0, 0, 0),
                       (14, 'msg-14', 'Second dinner invite', NULL, 1, 'iMessage', 725760010000000000, 0, 0, 0),
                       (15, 'msg-15', 'Third dinner invite', NULL, 1, 'iMessage', 725760020000000000, 0, 0, 0);
            INSERT INTO message (ROWID, guid, text, handle_id, service, date, is_from_me, item_type, associated_message_guid, associated_message_type)
                VALUES (11, 'tb-add', '', 2, 'iMessage', 725760001000000000, 0, 0, 'p:0/msg-10', 2000),
                       (12, 'tb-rem', '', 2, 'iMessage', 725760002000000000, 0, 0, 'p:0/msg-10', 3000),
                       (13, 'tb-keep', '', 1, 'iMessage', 725760003000000000, 1, 0, 'bp:msg-10', 2001);
            INSERT INTO chat_message_join (chat_id, message_id, message_date)
                VALUES (1, 10, 725760000000000000),
                       (1, 11, 725760001000000000),
                       (1, 12, 725760002000000000),
                       (1, 13, 725760003000000000),
                       (1, 14, 725760010000000000),
                       (1, 15, 725760020000000000);
            "#
        };
        let status = Command::new("/usr/bin/sqlite3")
            .args(["-batch", "-init", "/dev/null"])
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
            Arc::new(SystemCommandRunner::default()),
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

        let modern_root = tmp.path().join("modern");
        std::fs::create_dir_all(&modern_root).unwrap();
        create_test_chat_db(&modern_root.join("chat.db"), false);

        let modern = MacMessages::new(
            Arc::new(SystemCommandRunner::default()),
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
        assert_eq!(items["items"].as_array().unwrap().len(), 3);
        let tbs = items["items"][0]["tapbacks"].as_array().unwrap();
        assert_eq!(tbs.len(), 1, "Cancelled tapback 2000/3000 must fold out");
        assert_eq!(tbs[0]["type"], 2001);
        assert_eq!(tbs[0]["fromMe"], true);

        // Paged search: limit=2 returns newest 2 hits + nextBefore cursor -> page 2 returns oldest hit
        let page1 = modern
            .search(&json!({"query": "dinner", "limit": 2}), &cancel)
            .await
            .unwrap();
        assert_eq!(page1["items"].as_array().unwrap().len(), 2);
        assert_eq!(page1["truncated"], "limit");
        assert_eq!(page1["items"][0]["guid"], "msg-14");
        assert_eq!(page1["items"][1]["guid"], "msg-15");
        let next_before = page1["nextBefore"].clone();
        let page2 = modern
            .search(
                &json!({"query": "dinner", "limit": 2, "before": next_before}),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(page2["items"].as_array().unwrap().len(), 1);
        assert_eq!(page2["items"][0]["guid"], "msg-10");
        assert!(page2.get("truncated").is_none());

        let act = modern
            .activity(&json!({"since": "2023-12-31T00:00:00Z"}), &cancel)
            .await
            .unwrap();
        assert_eq!(act["items"].as_array().unwrap().len(), 1);
        assert_eq!(act["items"][0]["count"], 3);
    }

    #[tokio::test]
    async fn sqlite_query_uses_batch_init_dev_null_and_ignores_sqliterc() {
        use std::sync::Mutex as StdMutex;

        struct RecordingRunner {
            captured_args: StdMutex<Vec<String>>,
        }

        #[async_trait::async_trait]
        impl NativeCommandRunner for RecordingRunner {
            async fn run(
                &self,
                _program: &str,
                args: &[String],
                _stdin: Option<&[u8]>,
                _timeout: Duration,
                _cancel: &CancellationToken,
            ) -> Result<String, NativeCmdError> {
                *self.captured_args.lock().unwrap() = args.to_vec();
                Ok("[]".to_owned())
            }
        }

        let rec = Arc::new(RecordingRunner {
            captured_args: StdMutex::new(Vec::new()),
        });
        let tmp = tempfile::tempdir().unwrap();
        let rows = sqlite_query_readonly(
            rec.as_ref(),
            &tmp.path().join("chat.db"),
            "SELECT 1",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(rows.is_empty());
        let args = rec.captured_args.lock().unwrap().clone();
        assert!(args.windows(2).any(|w| w == ["-init", "/dev/null"]));
        assert!(args.contains(&"-batch".to_owned()));
        assert!(args.contains(&"-readonly".to_owned()));
        assert!(args.contains(&"-json".to_owned()));
    }

    #[tokio::test]
    async fn system_runner_sanitizes_stderr_and_enforces_stdout_cap() {
        // Error sanitization must never leak recipient, body, or local paths from stderr
        let err = sanitize_command_failure(
            "/usr/bin/osascript",
            Some(1),
            "execution error: Secret body to +15555550199 at /Users/alice/private.pdf (-1700)",
        );
        assert_eq!(err.code, "native_command_failed");
        assert!(!err.message.contains("Secret body"));
        assert!(!err.message.contains("+15555550199"));
        assert!(!err.message.contains("/Users/alice"));

        let auth_err = sanitize_command_failure(
            "/usr/bin/osascript",
            Some(1),
            "Not authorized to send Apple events to Messages. (-1743)",
        );
        assert_eq!(auth_err.code, "automation_denied");

        // Stdout byte ceiling triggers native_output_too_large
        let small_runner = SystemCommandRunner::with_max_stdout_bytes(64);
        let overflow = small_runner
            .run(
                "/bin/sh",
                &["-c".to_owned(), "printf '%0128d' 0".to_owned()],
                None,
                Duration::from_secs(5),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(overflow.code, "native_output_too_large");
    }

    #[test]
    fn prunes_stale_outbox_dirs_older_than_max_age_only() {
        let tmp = tempfile::tempdir().unwrap();
        let old_dir = tmp.path().join("send-old");
        let fresh_dir = tmp.path().join("send-fresh");
        let unrelated = tmp.path().join("keep-me");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&fresh_dir).unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(old_dir.join("a.txt"), b"old").unwrap();

        // Backdate send-old by 48 hours using touch -t
        let status = Command::new("/usr/bin/touch")
            .args(["-t", "202001010000"])
            .arg(&old_dir)
            .status()
            .unwrap();
        assert!(status.success());

        prune_stale_outbox_dirs(tmp.path(), OUTBOX_MAX_AGE);
        assert!(!old_dir.exists(), "send-old older than 24h must be removed");
        assert!(fresh_dir.exists(), "fresh send dir must be kept");
        assert!(unrelated.exists(), "unrelated dir must be kept");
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
            .args(["-batch", "-init", "/dev/null"])
            .arg(root.join("chat.db"))
            .arg(sql)
            .status()
            .unwrap();
        assert!(status.success());

        let msgs = MacMessages::new(
            Arc::new(SystemCommandRunner::default()),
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

    #[tokio::test]
    async fn search_scan_ceiling_emits_cursor_on_zero_hits_and_advances_from_last_scanned_row() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Messages");
        std::fs::create_dir_all(&root).unwrap();

        // 7 messages across timestamps (including tied timestamps on rows 4 & 3):
        // row 7 (newest): hit ("needle newest")
        // row 6: non-hit
        // row 5: non-hit
        // row 4: non-hit (same timestamp as row 3)
        // row 3: non-hit (same timestamp as row 4)
        // row 2: non-hit
        // row 1 (oldest): hit ("needle oldest")
        let sql = r#"
            CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT);
            CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, guid TEXT, chat_identifier TEXT, display_name TEXT, service_name TEXT);
            CREATE TABLE message (
                ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB,
                handle_id INTEGER, service TEXT, date INTEGER, is_from_me INTEGER,
                item_type INTEGER, associated_message_guid TEXT, associated_message_type INTEGER
            );
            CREATE TABLE chat_handle_join (ROWID INTEGER PRIMARY KEY, chat_id INTEGER, handle_id INTEGER);
            CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, message_date INTEGER);
            CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, guid TEXT, filename TEXT, transfer_name TEXT, mime_type TEXT, total_bytes INTEGER);
            CREATE TABLE message_attachment_join (ROWID INTEGER PRIMARY KEY, message_id INTEGER, attachment_id INTEGER);

            INSERT INTO handle VALUES (1, '+15555550100');
            INSERT INTO chat VALUES (1, 'any;-;+15555550100', '+15555550100', '', 'iMessage');
            INSERT INTO chat_handle_join VALUES (1, 1, 1);
            INSERT INTO message (ROWID, guid, text, handle_id, service, date, is_from_me, item_type, associated_message_type) VALUES
                (1, 'm-1', 'needle oldest', 1, 'iMessage', 725760001000000000, 0, 0, 0),
                (2, 'm-2', 'other 2', 1, 'iMessage', 725760002000000000, 0, 0, 0),
                (3, 'm-3', 'other 3', 1, 'iMessage', 725760003000000000, 0, 0, 0),
                (4, 'm-4', 'other 4', 1, 'iMessage', 725760003000000000, 0, 0, 0),
                (5, 'm-5', 'other 5', 1, 'iMessage', 725760005000000000, 0, 0, 0),
                (6, 'm-6', 'other 6', 1, 'iMessage', 725760006000000000, 0, 0, 0),
                (7, 'm-7', 'needle newest', 1, 'iMessage', 725760007000000000, 0, 0, 0);
            INSERT INTO chat_message_join VALUES
                (1, 1, 725760001000000000),
                (1, 2, 725760002000000000),
                (1, 3, 725760003000000000),
                (1, 4, 725760003000000000),
                (1, 5, 725760005000000000),
                (1, 6, 725760006000000000),
                (1, 7, 725760007000000000);
        "#;
        let status = Command::new("/usr/bin/sqlite3")
            .args(["-batch", "-init", "/dev/null"])
            .arg(root.join("chat.db"))
            .arg(sql)
            .status()
            .unwrap();
        assert!(status.success());

        let msgs = MacMessages::new(
            Arc::new(SystemCommandRunner::default()),
            root,
            tmp.path().join("outbox"),
        );
        let cancel = CancellationToken::new();

        // Case A: 1-hit-then-ceiling (scan ceiling=3, batch=2 -> scans rows 7,6,5; finds m-7; nextBefore MUST point to row 5, NOT row 7!)
        let p1 = msgs
            .search_with_bounds(&json!({"query": "needle", "limit": 5}), 3, 2, &cancel)
            .await
            .unwrap();
        assert_eq!(p1["items"].as_array().unwrap().len(), 1);
        assert_eq!(p1["items"][0]["guid"], "m-7");
        assert_eq!(p1["truncated"], "scan");
        assert_eq!(
            p1["nextBefore"]["id"], 5,
            "nextBefore must point to last SCANNED row (5), not last hit (7)"
        );

        // Case B: 0-hit scan ceiling continuing from row 5 (scans rows 4,3,2 -> 0 hits -> MUST STILL emit truncated="scan" + nextBefore id=2!)
        let p2 = msgs
            .search_with_bounds(
                &json!({"query": "needle", "limit": 5, "before": p1["nextBefore"]}),
                3,
                2,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(p2["items"].as_array().unwrap().len(), 0);
        assert_eq!(p2["truncated"], "scan");
        assert_eq!(
            p2["nextBefore"]["id"], 2,
            "0-hit scan ceiling must still emit nextBefore pointing to last scanned row (2)"
        );

        // Case C: Final continuation from row 2 -> finds oldest hit m-1 with no truncation and zero duplicates
        let p3 = msgs
            .search_with_bounds(
                &json!({"query": "needle", "limit": 5, "before": p2["nextBefore"]}),
                3,
                2,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(p3["items"].as_array().unwrap().len(), 1);
        assert_eq!(p3["items"][0]["guid"], "m-1");
        assert!(p3.get("truncated").is_none());
    }

    /// Build a Messages-free AppleScript harness that executes the exact production `on run argv`,
    /// `isPhoneRecipient`, and `isNotOnIMessageError` handlers from `BOTSEAT_SEND_APPLESCRIPT`
    /// against pure-AppleScript mock `resolveDestination` and `deliverEntry` stubs (never touching
    /// Messages.app or triggering any TCC prompt).
    #[cfg(target_os = "macos")]
    fn build_mock_applescript_harness(
        resolve_stub_body: &str,
        deliver_stub_body: &str,
        log_file: &Path,
    ) -> String {
        let logic_start = BOTSEAT_SEND_APPLESCRIPT
            .find("on isPhoneRecipient(")
            .expect("BOTSEAT_SEND_APPLESCRIPT must contain isPhoneRecipient");
        let prod_logic = &BOTSEAT_SEND_APPLESCRIPT[logic_start..];
        assert!(
            !prod_logic.contains("Messages"),
            "production AppleScript orchestration must stay decoupled from Messages.app"
        );
        let escaped_log = log_file.to_string_lossy().replace('"', "\\\"");
        let harness = format!(
            r#"on appendLog(entryLine)
	do shell script "printf '%s\\n' " & quoted form of entryLine & " >> " & quoted form of "{escaped_log}"
end appendLog

on resolveDestination(modeFlag, addrStr, svcChoice)
	my appendLog("resolve:" & modeFlag & ":" & svcChoice & ":" & addrStr)
{resolve_stub_body}
end resolveDestination

on deliverEntry(entryVal, destTarget)
	my appendLog("send:" & destTarget & ":" & (entryVal as text))
{deliver_stub_body}
end deliverEntry

{prod_logic}"#
        );
        assert!(
            !harness.contains("application \"Messages\""),
            "mock AppleScript harness must never reference Messages.app"
        );
        harness
    }

    #[cfg(target_os = "macos")]
    struct MockHarnessOsascriptRunner {
        resolve_stub_body: String,
        deliver_stub_body: String,
        log_file: PathBuf,
    }

    #[cfg(target_os = "macos")]
    #[async_trait::async_trait]
    impl NativeCommandRunner for MockHarnessOsascriptRunner {
        async fn run(
            &self,
            program: &str,
            args: &[String],
            stdin: Option<&[u8]>,
            timeout: Duration,
            cancel: &CancellationToken,
        ) -> Result<String, NativeCmdError> {
            if program == "/usr/bin/osascript" {
                let mut patched_args = args.to_vec();
                patched_args[1] = build_mock_applescript_harness(
                    &self.resolve_stub_body,
                    &self.deliver_stub_body,
                    &self.log_file,
                );
                return SystemCommandRunner::default()
                    .run(program, &patched_args, stdin, timeout, cancel)
                    .await;
            }
            Ok("[]".to_owned())
        }
    }

    #[tokio::test]
    async fn send_applescript_sms_fallback_rules_are_strictly_scoped() {
        // Structural checks (run on all platforms): resolution and send are separate try blocks,
        // SMS fallback requires phone-like recipient + not-on-iMessage error, and send block has no SMS fallback.
        let resolve_pos = BOTSEAT_SEND_APPLESCRIPT
            .find("set destTarget to my resolveDestination(modeFlag, addrStr, svcChoice)")
            .unwrap();
        let send_loop_pos = BOTSEAT_SEND_APPLESCRIPT
            .find("repeat with entryRef in outboundQueue")
            .unwrap();
        assert!(
            resolve_pos < send_loop_pos,
            "destination resolution must complete before entering the send loop"
        );
        let send_phase = &BOTSEAT_SEND_APPLESCRIPT[send_loop_pos..];
        assert!(
            !send_phase.contains(r#""SMS""#),
            "send phase must never attempt SMS fallback"
        );
        assert!(send_phase.contains(r#"return "send_uncertain""#));

        #[cfg(target_os = "macos")]
        {
            let cancel = CancellationToken::new();

            // (a) Error AFTER send is invoked (e.g. -1712 timeout, -128 cancel, or -1728 inside deliverEntry)
            // MUST NEVER fall back to SMS and MUST surface as `send_uncertain`.
            for (err_msg, err_code) in [
                ("AppleEvent timed out.", -1712),
                ("User canceled.", -128),
                ("Transient send error.", -1728),
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let log_file = tmp.path().join("events.log");
                let runner = Arc::new(MockHarnessOsascriptRunner {
                    resolve_stub_body: r#"	return "target:" & svcChoice & ":" & addrStr"#
                        .to_owned(),
                    deliver_stub_body: format!(r#"	error "{err_msg}" number {err_code}"#),
                    log_file: log_file.clone(),
                });
                let msgs =
                    MacMessages::new(runner, tmp.path().to_path_buf(), tmp.path().join("outbox"));
                let err = msgs
                    .send_message(
                        &json!({"to": "+15555550199", "text": "No SMS retry after send", "service": "auto"}),
                        &cancel,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(
                    err.code, "send_uncertain",
                    "post-send error ({err_code}) must return send_uncertain"
                );
                let log = std::fs::read_to_string(&log_file).unwrap();
                assert!(
                    !log.contains("resolve:participant:SMS:"),
                    "post-send error ({err_code}) must never trigger SMS fallback; log:\n{log}"
                );
                assert_eq!(
                    log.lines().filter(|l| l.starts_with("send:")).count(),
                    1,
                    "send must be invoked at most once; log:\n{log}"
                );
            }

            // (b) Email recipient with auto service MUST NEVER fall back to SMS on iMessage resolution failure (-1728).
            {
                let tmp = tempfile::tempdir().unwrap();
                let log_file = tmp.path().join("events.log");
                let runner = Arc::new(MockHarnessOsascriptRunner {
                    resolve_stub_body: r#"	error "Can't get buddy." number -1728"#.to_owned(),
                    deliver_stub_body: String::new(),
                    log_file: log_file.clone(),
                });
                let msgs =
                    MacMessages::new(runner, tmp.path().to_path_buf(), tmp.path().join("outbox"));
                let err = msgs
                    .send_message(
                        &json!({"to": "alex@example.com", "text": "Email recipient", "service": "auto"}),
                        &cancel,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(err.code, "chat_not_found");
                let log = std::fs::read_to_string(&log_file).unwrap();
                assert!(
                    !log.contains("resolve:participant:SMS:"),
                    "email recipient must never trigger SMS fallback; log:\n{log}"
                );
                assert_eq!(log.lines().filter(|l| l.starts_with("send:")).count(), 0);
            }

            // (c) Phone recipient not on iMessage (-1728 during resolution) with auto service DOES fall back to SMS
            // and delivers once via SMS; non-registration resolution errors (-1712, -128) do NOT fall back to SMS.
            {
                let tmp = tempfile::tempdir().unwrap();
                let log_file = tmp.path().join("events.log");
                let runner = Arc::new(MockHarnessOsascriptRunner {
                    resolve_stub_body: r#"	if svcChoice is "SMS" then
		return "target:SMS:" & addrStr
	end if
	error "Can't get buddy." number -1728"#
                        .to_owned(),
                    deliver_stub_body: String::new(),
                    log_file: log_file.clone(),
                });
                let msgs =
                    MacMessages::new(runner, tmp.path().to_path_buf(), tmp.path().join("outbox"));
                let ok = msgs
                    .send_message(
                        &json!({"to": "+15555550199", "text": "SMS fallback test", "service": "auto"}),
                        &cancel,
                    )
                    .await
                    .unwrap();
                assert_eq!(ok["kind"], "send");
                let log = std::fs::read_to_string(&log_file).unwrap();
                let lines: Vec<&str> = log.lines().collect();
                assert_eq!(
                    lines,
                    vec![
                        "resolve:participant:auto:+15555550199",
                        "resolve:participant:SMS:+15555550199",
                        "send:target:SMS:+15555550199:SMS fallback test",
                    ]
                );
            }

            // Resolution timeout (-1712) must NOT trigger SMS fallback either.
            {
                let tmp = tempfile::tempdir().unwrap();
                let log_file = tmp.path().join("events.log");
                let runner = Arc::new(MockHarnessOsascriptRunner {
                    resolve_stub_body: r#"	error "AppleEvent timed out." number -1712"#.to_owned(),
                    deliver_stub_body: String::new(),
                    log_file: log_file.clone(),
                });
                let msgs =
                    MacMessages::new(runner, tmp.path().to_path_buf(), tmp.path().join("outbox"));
                let err = msgs
                    .send_message(
                        &json!({"to": "+15555550199", "text": "Timeout on resolve", "service": "auto"}),
                        &cancel,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(err.code, "native_command_failed");
                let log = std::fs::read_to_string(&log_file).unwrap();
                assert!(!log.contains("resolve:participant:SMS:"));
            }

            // (d) Explicit service="iMessage" with phone recipient MUST NEVER fall back to SMS.
            {
                let tmp = tempfile::tempdir().unwrap();
                let log_file = tmp.path().join("events.log");
                let runner = Arc::new(MockHarnessOsascriptRunner {
                    resolve_stub_body: r#"	if svcChoice is "SMS" then
		return "target:SMS:" & addrStr
	end if
	error "Can't get buddy." number -1728"#
                        .to_owned(),
                    deliver_stub_body: String::new(),
                    log_file: log_file.clone(),
                });
                let msgs =
                    MacMessages::new(runner, tmp.path().to_path_buf(), tmp.path().join("outbox"));
                let err = msgs
                    .send_message(
                        &json!({"to": "+15555550199", "text": "Strict iMessage", "service": "iMessage"}),
                        &cancel,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(err.code, "chat_not_found");
                let log = std::fs::read_to_string(&log_file).unwrap();
                assert!(
                    !log.contains("resolve:participant:SMS:"),
                    "explicit iMessage must never fall back to SMS; log:\n{log}"
                );
            }
        }
    }

    #[tokio::test]
    async fn search_uses_indexed_date_plan_without_temp_btree_and_preserves_paging_for_both_epochs()
    {
        let tmp = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();

        for (label, use_seconds) in [("nanoseconds", false), ("legacy_seconds", true)] {
            let root = tmp.path().join(label);
            std::fs::create_dir_all(&root).unwrap();
            let db_path = root.join("chat.db");

            let mul: i64 = if use_seconds { 1 } else { 1_000_000_000 };
            let sql = format!(
                r#"
                CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT);
                CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, guid TEXT, chat_identifier TEXT, display_name TEXT, service_name TEXT);
                CREATE TABLE message (
                    ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB,
                    handle_id INTEGER, service TEXT, date INTEGER, is_from_me INTEGER,
                    item_type INTEGER, associated_message_guid TEXT, associated_message_type INTEGER
                );
                CREATE INDEX message_idx_date ON message(date);
                CREATE TABLE chat_handle_join (ROWID INTEGER PRIMARY KEY, chat_id INTEGER, handle_id INTEGER);
                CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, message_date INTEGER, PRIMARY KEY (chat_id, message_id));
                CREATE INDEX chat_message_join_idx_message_id ON chat_message_join(message_id);
                CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, guid TEXT, filename TEXT, transfer_name TEXT, mime_type TEXT, total_bytes INTEGER);
                CREATE TABLE message_attachment_join (ROWID INTEGER PRIMARY KEY, message_id INTEGER, attachment_id INTEGER);

                INSERT INTO handle VALUES (1, '+15555550100');
                INSERT INTO chat VALUES (1, 'any;-;+15555550100', '+15555550100', '', 'iMessage');
                INSERT INTO chat_handle_join VALUES (1, 1, 1);
                INSERT INTO message (ROWID, guid, text, handle_id, service, date, is_from_me, item_type, associated_message_type) VALUES
                    (1, 'm-1', 'alpha hit 1', 1, 'iMessage', {d1}, 0, 0, 0),
                    (2, 'm-2', 'noise 2',     1, 'iMessage', {d2}, 0, 0, 0),
                    (3, 'm-3', 'alpha hit 3', 1, 'iMessage', {d3}, 0, 0, 0),
                    (4, 'm-4', 'alpha hit 4', 1, 'iMessage', {d3}, 0, 0, 0),
                    (5, 'm-5', 'noise 5',     1, 'iMessage', {d5}, 0, 0, 0),
                    (6, 'm-6', 'alpha hit 6', 1, 'iMessage', {d6}, 0, 0, 0);
                INSERT INTO chat_message_join VALUES
                    (1, 1, {d1}), (1, 2, {d2}), (1, 3, {d3}), (1, 4, {d3}), (1, 5, {d5}), (1, 6, {d6});
                "#,
                d1 = 725_760_001 * mul,
                d2 = 725_760_002 * mul,
                d3 = 725_760_003 * mul,
                d5 = 725_760_005 * mul,
                d6 = 725_760_006 * mul,
            );
            let status = Command::new("/usr/bin/sqlite3")
                .args(["-batch", "-init", "/dev/null"])
                .arg(&db_path)
                .arg(&sql)
                .status()
                .unwrap();
            assert!(status.success(), "{label} fixture creation failed");

            let msgs = MacMessages::new(
                Arc::new(SystemCommandRunner::default()),
                root,
                tmp.path().join(format!("outbox-{label}")),
            );
            let schema = msgs.schema(&cancel).await.unwrap();
            assert_eq!(
                schema.date_scale,
                if use_seconds {
                    DateScale::Seconds
                } else {
                    DateScale::Nanoseconds
                }
            );

            // Verify EXPLAIN QUERY PLAN for initial, external-ms, and exact-raw batch queries has
            // NO TEMP B-TREE for ordering and uses `message_idx_date`.
            let external_ms = APPLE_EPOCH_MS + 725_760_003 * 1_000;
            let raw_cutoff = 725_760_003 * mul;
            for cursor in [
                None,
                Some(SearchBatchCursor::ExternalMs {
                    ms: external_ms,
                    id: 4,
                }),
                Some(SearchBatchCursor::ExactRaw {
                    raw_date: raw_cutoff,
                    id: 4,
                }),
            ] {
                let batch_sql = build_search_batch_sql(&schema, cursor.as_ref(), 250);
                let plan_out = Command::new("/usr/bin/sqlite3")
                    .args(["-batch", "-init", "/dev/null", "-readonly"])
                    .arg(&db_path)
                    .arg(format!("EXPLAIN QUERY PLAN {batch_sql}"))
                    .output()
                    .expect("sqlite3 EXPLAIN QUERY PLAN must run");
                assert!(
                    plan_out.status.success(),
                    "{label} EXPLAIN QUERY PLAN failed"
                );
                let plan_text = String::from_utf8_lossy(&plan_out.stdout).into_owned();
                assert!(
                    plan_text.contains("message_idx_date"),
                    "{label} plan should use message_idx_date, got: {plan_text}"
                );
                assert!(
                    !plan_text.contains("TEMP B-TREE"),
                    "{label} plan must not use TEMP B-TREE for main ordering, got: {plan_text}"
                );
            }

            // Paging across all 4 hits with limit=2 and small batch_size=2 must match exact order
            // (including tied timestamps m-4 vs m-3) with zero duplicates or skips.
            let page1 = msgs
                .search_with_bounds(&json!({"query": "alpha", "limit": 2}), 50, 2, &cancel)
                .await
                .unwrap();
            assert_eq!(page1["truncated"], "limit");
            let g1: Vec<&str> = page1["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| i["guid"].as_str())
                .collect();
            assert_eq!(g1, vec!["m-4", "m-6"], "{label} page 1 mismatch");

            let page2 = msgs
                .search_with_bounds(
                    &json!({"query": "alpha", "limit": 2, "before": page1["nextBefore"]}),
                    50,
                    2,
                    &cancel,
                )
                .await
                .unwrap();
            assert!(page2.get("truncated").is_none());
            let g2: Vec<&str> = page2["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| i["guid"].as_str())
                .collect();
            assert_eq!(g2, vec!["m-1", "m-3"], "{label} page 2 mismatch");
        }
    }
}
