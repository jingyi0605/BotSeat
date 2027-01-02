//! Materials Space (`library_entries` & `assets`) repository (`FP-045`).
//!
//! Uses `0001_init.sql` composite & GIN indexes (`idx_library_entries_owner_kind_trash_updated`,
//! `idx_library_entries_system_tags_gin`, `idx_library_entries_custom_tags_gin`,
//! `idx_library_entries_outcome_links_gin`) for sub-150ms P95 at 10,000+ entries.

use std::collections::BTreeMap;

use botseat_core::enums::{LibraryEntryKind, MessageSenderKind};
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::{
    LibraryCursor, LibraryOutcomeLink, OutcomeLinkRelation, SYS_TAG_LINKED,
    derive_library_system_tags,
};
use botseat_core::models::{ChannelMessage, LibraryEntry};
use botseat_core::outcome::OutcomeErrors;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;

/// Filter parameters for `GET /api/v0/library/entries`.
#[derive(Debug, Clone)]
pub struct LibraryQuery {
    pub owner_id: String,
    /// `all` | `notes` | `user_sent` | `bot_sent` | `trash`
    pub scope: String,
    pub tags: Vec<String>,
    pub q: Option<String>,
    pub bot_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    pub include_child_outcomes: bool,
    pub hidden_bot_ids: Vec<Uuid>,
    /// `recent` | `created` | `opened`
    pub sort: String,
    pub cursor: Option<LibraryCursor>,
    pub limit: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryScopeCounts {
    pub all: i64,
    pub notes: i64,
    pub user_sent: i64,
    pub bot_sent: i64,
    pub archived: i64,
    pub trash: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryTagFacet {
    pub tag: String,
    pub key: String,
    pub kind: &'static str,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryListPage {
    pub items: Vec<LibraryEntry>,
    pub next_cursor: Option<String>,
    pub facets: Vec<LibraryTagFacet>,
    pub scope_counts: LibraryScopeCounts,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeTrashedLibraryReport {
    pub deleted_entries: u64,
    pub deleted_asset_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LibraryRepo {
    pool: PgPool,
}

impl LibraryRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get_entry(&self, entry_id: Uuid) -> Result<Option<LibraryEntry>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                   asset_sha256, file_name, mime_type, pinned, last_opened_at,
                   system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                   archived_at, archive_purge_at, created_at, updated_at
            FROM library_entries
            WHERE id = $1
            "#,
        )
        .bind(entry_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_entry).transpose()
    }

    pub async fn list_group_files(
        &self,
        owner_id: &str,
        channel_id: Uuid,
    ) -> Result<Vec<LibraryEntry>, DbError> {
        let rows = sqlx::query(
            "SELECT * FROM library_entries
             WHERE owner_id = $1 AND group_channel_id = $2
               AND archived_at IS NULL AND trashed_at IS NULL
             ORDER BY pinned DESC, updated_at DESC, id DESC LIMIT 100",
        )
        .bind(owner_id)
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_entry).collect()
    }

    /// Publish group files in the message transaction so the first event-driven read sees them.
    pub(super) async fn index_group_files_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        msg: &ChannelMessage,
    ) -> Result<(), DbError> {
        let Some(files) = msg.metadata["attachments"]
            .as_array()
            .filter(|a| !a.is_empty())
        else {
            return Ok(());
        };
        let owner = sqlx::query_scalar::<_, String>(
            "SELECT metadata->>'ownerUserId' FROM channels
             WHERE id = $1 AND kind = 'group' AND metadata->>'ownerUserId' IS NOT NULL",
        )
        .bind(msg.channel_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(owner) = owner else { return Ok(()) };
        let origin = if msg.sender_kind == MessageSenderKind::User {
            "user"
        } else {
            "bot"
        };
        for file in files {
            let Some(sha) = file["sha256"]
                .as_str()
                .or_else(|| file["assetRef"].as_str()?.strip_prefix("asset:"))
            else {
                continue;
            };
            let name = file["fileName"].as_str().filter(|s| !s.is_empty());
            let mime = file["mimeType"].as_str();
            let tags = derive_library_system_tags(mime, name, "chat_attachment", false);
            sqlx::query(
                r#"
                INSERT INTO library_entries (id, owner_id, group_channel_id, kind, source_kind,
                    origin, title, file_name, asset_sha256, mime_type, system_tags)
                SELECT $1, $2, $3, 'file', 'chat_attachment', $4,
                       COALESCE($5, left(sha256, 8)), $5, sha256, COALESCE($6, mime_type), $7
                FROM assets WHERE sha256 = $8
                ON CONFLICT (group_channel_id, asset_sha256) WHERE group_channel_id IS NOT NULL
                DO UPDATE SET title = EXCLUDED.title, file_name = EXCLUDED.file_name,
                    mime_type = EXCLUDED.mime_type, origin = EXCLUDED.origin,
                    system_tags = EXCLUDED.system_tags, trashed_at = NULL, trash_purge_at = NULL,
                    updated_at = now()
                "#,
            )
            .bind(new_uuid_v7())
            .bind(&owner)
            .bind(msg.channel_id)
            .bind(origin)
            .bind(name)
            .bind(mime)
            .bind(tags)
            .bind(sha)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    pub async fn get_entry_by_dedupe_key(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<LibraryEntry>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                   asset_sha256, file_name, mime_type, pinned, last_opened_at,
                   system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                   archived_at, archive_purge_at, created_at, updated_at
            FROM library_entries
            WHERE dedupe_key = $1
            "#,
        )
        .bind(dedupe_key)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_entry).transpose()
    }

    /// Upsert or merge a Library entry inside a transaction:
    /// - If `entry.dedupe_key` exists, updates metadata and merges `outcome_links`.
    /// - Otherwise, for non-`direct_upload` files with `asset_sha256`, merges into an existing
    ///   non-`direct_upload` entry of the same owner & `asset_sha256` to deduplicate across sources
    ///   (`FP-045` Req 8.2).
    pub async fn upsert_or_merge_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        entry: &LibraryEntry,
    ) -> Result<LibraryEntry, DbError> {
        let existing_row = if let Some(ref dk) = entry.dedupe_key {
            sqlx::query(
                r#"
                SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                       asset_sha256, file_name, mime_type, pinned, last_opened_at,
                       system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                       archived_at, archive_purge_at, created_at, updated_at
                FROM library_entries
                WHERE dedupe_key = $1
                FOR UPDATE
                "#,
            )
            .bind(dk)
            .fetch_optional(&mut **tx)
            .await?
        } else if entry.kind == LibraryEntryKind::File
            && entry.source_kind != "direct_upload"
            && entry.source_kind != "forwarded_archive"
            && entry.asset_sha256.is_some()
        {
            sqlx::query(
                r#"
                SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                       asset_sha256, file_name, mime_type, pinned, last_opened_at,
                       system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                       archived_at, archive_purge_at, created_at, updated_at
                FROM library_entries
                WHERE owner_id = $1
                  AND asset_sha256 = $2
                  AND group_channel_id IS NULL
                  AND source_kind <> 'direct_upload'
                  AND archived_at IS NULL
                ORDER BY created_at ASC
                LIMIT 1
                FOR UPDATE
                "#,
            )
            .bind(&entry.owner_id)
            .bind(&entry.asset_sha256)
            .fetch_optional(&mut **tx)
            .await?
        } else {
            None
        };

        if let Some(row) = existing_row {
            let existing = row_to_entry(&row)?;
            let merged_links = merge_outcome_links(&existing.outcome_links, &entry.outcome_links);
            let has_links = merged_links.as_array().is_some_and(|a| !a.is_empty());
            let mut merged_sys = derive_library_system_tags(
                entry.mime_type.as_deref().or(existing.mime_type.as_deref()),
                entry.file_name.as_deref().or(existing.file_name.as_deref()),
                if existing.source_kind == "outcome_output" || entry.source_kind == "outcome_output"
                {
                    "outcome_output"
                } else {
                    &existing.source_kind
                },
                has_links,
            );
            for t in &existing.system_tags {
                if !merged_sys.contains(t) {
                    merged_sys.push(t.clone());
                }
            }
            merged_sys.sort();

            let updated_row = sqlx::query(
                r#"
                UPDATE library_entries
                SET title = $2,
                    search_snippet = COALESCE($3, search_snippet),
                    asset_sha256 = COALESCE($4, asset_sha256),
                    file_name = COALESCE($5, file_name),
                    mime_type = COALESCE($6, mime_type),
                    system_tags = $7,
                    outcome_links = $8,
                    pinned = CASE WHEN $9::timestamptz IS NOT NULL THEN false ELSE pinned END,
                    trashed_at = $9,
                    trash_purge_at = CASE WHEN $9::timestamptz IS NULL THEN NULL ELSE COALESCE($10, trash_purge_at) END,
                    bot_id = COALESCE(bot_id, $11),
                    archived_at = CASE WHEN $12::timestamptz IS NOT NULL THEN COALESCE(archived_at, $12) ELSE archived_at END,
                    archive_purge_at = CASE WHEN $12::timestamptz IS NOT NULL THEN COALESCE(archive_purge_at, $13) ELSE archive_purge_at END,
                    updated_at = now()
                WHERE id = $1
                RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                          asset_sha256, file_name, mime_type, pinned, last_opened_at,
                          system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                          archived_at, archive_purge_at, created_at, updated_at
                "#,
            )
            .bind(existing.id)
            .bind(&entry.title)
            .bind(&entry.search_snippet)
            .bind(&entry.asset_sha256)
            .bind(&entry.file_name)
            .bind(&entry.mime_type)
            .bind(&merged_sys)
            .bind(&merged_links)
            .bind(entry.trashed_at)
            .bind(entry.trash_purge_at)
            .bind(entry.bot_id)
            .bind(entry.archived_at)
            .bind(entry.archive_purge_at)
            .fetch_one(&mut **tx)
            .await?;
            return row_to_entry(&updated_row);
        }

        let row = sqlx::query(
            r#"
            INSERT INTO library_entries (
                id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                asset_sha256, file_name, mime_type, pinned, last_opened_at,
                system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                archived_at, archive_purge_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9,
                $10, $11, $12, $13, $14,
                $15, $16, $17, $18, $19,
                $20, $21, $22, $23
            )
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry.id)
        .bind(&entry.owner_id)
        .bind(entry.bot_id)
        .bind(entry.kind.as_str())
        .bind(&entry.source_kind)
        .bind(entry.origin.as_str())
        .bind(&entry.dedupe_key)
        .bind(&entry.title)
        .bind(&entry.search_snippet)
        .bind(&entry.asset_sha256)
        .bind(&entry.file_name)
        .bind(&entry.mime_type)
        .bind(entry.pinned)
        .bind(entry.last_opened_at)
        .bind(&entry.system_tags)
        .bind(&entry.custom_tags)
        .bind(&entry.outcome_links)
        .bind(entry.trashed_at)
        .bind(entry.trash_purge_at)
        .bind(entry.archived_at)
        .bind(entry.archive_purge_at)
        .bind(entry.created_at)
        .bind(entry.updated_at)
        .fetch_one(&mut **tx)
        .await?;
        row_to_entry(&row)
    }

    /// Paginated filtered Materials Space query with `scopeCounts` and tag `facets`.
    pub async fn list_entries(&self, query: &LibraryQuery) -> Result<LibraryListPage, DbError> {
        let limit = query.limit.clamp(1, 100);
        let is_trash = query.scope == "trash";
        let is_archived = query.scope == "archived";

        // Expand child outcomes if requested
        let mut target_outcome_ids: Vec<Uuid> = Vec::new();
        if let Some(oid) = query.outcome_id {
            target_outcome_ids.push(oid);
            if query.include_child_outcomes {
                let children: Vec<Uuid> = sqlx::query_scalar(
                    r#"
                    SELECT id
                    FROM outcomes
                    WHERE owner_id = $1
                      AND metadata->>'parentOutcomeId' = $2
                    "#,
                )
                .bind(&query.owner_id)
                .bind(oid.to_string())
                .fetch_all(&self.pool)
                .await?;
                target_outcome_ids.extend(children);
            }
        }

        let sys_tags: Vec<String> = query
            .tags
            .iter()
            .filter(|t| t.starts_with("sys:"))
            .cloned()
            .collect();
        let custom_tags: Vec<String> = query
            .tags
            .iter()
            .filter(|t| !t.starts_with("sys:"))
            .cloned()
            .collect();
        let q_pattern = query
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let escaped = s
                    .to_lowercase()
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                format!("%{escaped}%")
            });

        let outcome_link_filters: Vec<String> =
            target_outcome_ids.iter().map(|id| id.to_string()).collect();

        let sort_expr = match query.sort.as_str() {
            "created" => "le.created_at",
            "opened" => "COALESCE(le.last_opened_at, TIMESTAMPTZ '0001-01-01 00:00:00+00')",
            _ => "le.updated_at",
        };
        let order_clause = if is_trash {
            format!("{sort_expr} DESC, le.id DESC")
        } else {
            format!("le.pinned DESC, {sort_expr} DESC, le.id DESC")
        };

        let cur_pinned = if is_trash {
            None
        } else {
            query.cursor.as_ref().map(|c| c.pinned)
        };
        let cur_ts = query.cursor.as_ref().map(|c| c.ts);
        let cur_id = query.cursor.as_ref().map(|c| c.id);
        let effective_hidden_bot_ids: Vec<Uuid> =
            if query.bot_id.is_none() && query.outcome_id.is_none() {
                query.hidden_bot_ids.clone()
            } else {
                Vec::new()
            };

        let cursor_clause = if is_trash {
            format!(
                "($10::timestamptz IS NULL OR {sort_expr} < $10 OR ({sort_expr} = $10 AND le.id < $11))"
            )
        } else {
            format!(
                "($9::boolean IS NULL OR (le.pinned < $9) OR (le.pinned = $9 AND {sort_expr} < $10) OR (le.pinned = $9 AND {sort_expr} = $10 AND le.id < $11))"
            )
        };

        let sql = format!(
            r#"
            SELECT le.id, le.owner_id, le.bot_id, le.kind, le.source_kind, le.origin, le.dedupe_key, le.title, le.search_snippet,
                   le.asset_sha256, le.file_name, le.mime_type, le.pinned, le.last_opened_at,
                   le.system_tags, le.custom_tags, le.outcome_links, le.trashed_at, le.trash_purge_at,
                   le.archived_at, le.archive_purge_at, le.created_at, le.updated_at
            FROM library_entries le
            LEFT JOIN bots b ON b.id = le.bot_id
            WHERE le.owner_id = $1
              AND (
                  ($2 = true AND le.trashed_at IS NOT NULL)
                  OR ($13 = true AND le.archived_at IS NOT NULL AND le.trashed_at IS NULL)
                  OR ($2 = false AND $13 = false AND le.trashed_at IS NULL AND le.archived_at IS NULL)
              )
              AND (
                  $3 = 'all' OR $3 = 'trash' OR $3 = 'archived'
                  OR ($3 = 'notes' AND le.kind = 'note')
                  OR ($3 = 'user_sent' AND le.kind = 'file' AND le.origin = 'user')
                  OR ($3 = 'bot_sent' AND le.kind = 'file' AND le.origin = 'bot')
              )
              AND (cardinality($4::text[]) = 0 OR le.system_tags @> $4)
              AND (cardinality($5::text[]) = 0 OR le.custom_tags @> $5)
              AND (
                  $6::text IS NULL
                  OR LOWER(le.title) LIKE $6 ESCAPE '\'
                  OR LOWER(COALESCE(le.file_name, '')) LIKE $6 ESCAPE '\'
                  OR LOWER(COALESCE(le.search_snippet, '')) LIKE $6 ESCAPE '\'
                  OR LOWER(COALESCE(b.name, '')) LIKE $6 ESCAPE '\'
                  OR EXISTS (
                      SELECT 1
                      FROM unnest(le.custom_tags) AS ct
                      WHERE LOWER(ct) LIKE $6 ESCAPE '\'
                  )
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId' AND o.owner_id = $1
                      WHERE LOWER(o.title) LIKE $6 ESCAPE '\'
                  )
              )
              AND (
                  cardinality($7::text[]) = 0
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      WHERE lnk->>'outcomeId' = ANY($7)
                  )
              )
              AND (
                  $8::uuid IS NULL
                  OR le.bot_id = $8
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId'
                      WHERE o.lead_bot_id = $8
                  )
              )
              AND (
                  cardinality($14::uuid[]) = 0
                  OR le.bot_id IS NULL
                  OR NOT (le.bot_id = ANY($14::uuid[]))
              )
              AND {cursor_clause}
            ORDER BY {order_clause}
            LIMIT $12
            "#
        );

        let rows = sqlx::query(&sql)
            .bind(&query.owner_id)
            .bind(is_trash)
            .bind(&query.scope)
            .bind(&sys_tags)
            .bind(&custom_tags)
            .bind(&q_pattern)
            .bind(&outcome_link_filters)
            .bind(query.bot_id)
            .bind(cur_pinned)
            .bind(cur_ts)
            .bind(cur_id)
            .bind(limit + 1)
            .bind(is_archived)
            .bind(&effective_hidden_bot_ids)
            .fetch_all(&self.pool)
            .await?;

        let mut items: Vec<LibraryEntry> =
            rows.iter().map(row_to_entry).collect::<Result<_, _>>()?;
        let next_cursor = if items.len() as i64 > limit {
            items.truncate(limit as usize);
            match items.last() {
                Some(last) => {
                    let ts = match query.sort.as_str() {
                        "created" => last.created_at,
                        "opened" => last.last_opened_at.unwrap_or_else(|| {
                            DateTime::parse_from_rfc3339("0001-01-01T00:00:00Z")
                                .expect("valid epoch")
                                .with_timezone(&Utc)
                        }),
                        _ => last.updated_at,
                    };
                    let pinned = !is_trash && last.pinned;
                    let cur = LibraryCursor {
                        pinned,
                        pinned_at: if pinned { Some(last.updated_at) } else { None },
                        ts,
                        id: last.id,
                    };
                    Some(cur.encode().map_err(DbError::Core)?)
                }
                None => None,
            }
        } else {
            None
        };

        // Scope counts in a single aggregation pass using owner_id composite index
        let sc_row = sqlx::query(
            r#"
            SELECT
                COUNT(*) FILTER (WHERE le.trashed_at IS NULL AND le.archived_at IS NULL)::bigint AS all_cnt,
                COUNT(*) FILTER (WHERE le.trashed_at IS NULL AND le.archived_at IS NULL AND le.kind = 'note')::bigint AS notes_cnt,
                COUNT(*) FILTER (WHERE le.trashed_at IS NULL AND le.archived_at IS NULL AND le.kind = 'file' AND le.origin = 'user')::bigint AS user_sent_cnt,
                COUNT(*) FILTER (WHERE le.trashed_at IS NULL AND le.archived_at IS NULL AND le.kind = 'file' AND le.origin = 'bot')::bigint AS bot_sent_cnt,
                COUNT(*) FILTER (WHERE le.archived_at IS NOT NULL AND le.trashed_at IS NULL)::bigint AS archived_cnt,
                COUNT(*) FILTER (WHERE le.trashed_at IS NOT NULL)::bigint AS trash_cnt
            FROM library_entries le
            LEFT JOIN bots b ON b.id = le.bot_id
            WHERE le.owner_id = $1
              AND (
                  $2::text IS NULL
                  OR LOWER(le.title) LIKE $2 ESCAPE '\'
                  OR LOWER(COALESCE(le.file_name, '')) LIKE $2 ESCAPE '\'
                  OR LOWER(COALESCE(le.search_snippet, '')) LIKE $2 ESCAPE '\'
                  OR LOWER(COALESCE(b.name, '')) LIKE $2 ESCAPE '\'
                  OR EXISTS (
                      SELECT 1
                      FROM unnest(le.custom_tags) AS ct
                      WHERE LOWER(ct) LIKE $2 ESCAPE '\'
                  )
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId' AND o.owner_id = $1
                      WHERE LOWER(o.title) LIKE $2 ESCAPE '\'
                  )
              )
              AND (
                  cardinality($3::text[]) = 0
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      WHERE lnk->>'outcomeId' = ANY($3)
                  )
              )
              AND (
                  $4::uuid IS NULL
                  OR le.bot_id = $4
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId'
                      WHERE o.lead_bot_id = $4
                  )
              )
              AND (
                  cardinality($5::uuid[]) = 0
                  OR le.bot_id IS NULL
                  OR NOT (le.bot_id = ANY($5::uuid[]))
              )
            "#,
        )
        .bind(&query.owner_id)
        .bind(&q_pattern)
        .bind(&outcome_link_filters)
        .bind(query.bot_id)
        .bind(&effective_hidden_bot_ids)
        .fetch_one(&self.pool)
        .await?;

        let scope_counts = LibraryScopeCounts {
            all: sc_row.try_get("all_cnt")?,
            notes: sc_row.try_get("notes_cnt")?,
            user_sent: sc_row.try_get("user_sent_cnt")?,
            bot_sent: sc_row.try_get("bot_sent_cnt")?,
            archived: sc_row.try_get("archived_cnt")?,
            trash: sc_row.try_get("trash_cnt")?,
        };

        // Tag facets over entries matching current scope, bot, hidden-bot, outcome, and search query
        let facet_rows = sqlx::query(
            r#"
            SELECT tag, COUNT(*)::bigint AS cnt
            FROM (
                SELECT DISTINCT le.id, unnest(le.system_tags || le.custom_tags) AS tag
                FROM library_entries le
                LEFT JOIN bots b ON b.id = le.bot_id
                WHERE le.owner_id = $1
                  AND (
                      ($2 = true AND le.trashed_at IS NOT NULL)
                      OR ($3 = true AND le.archived_at IS NOT NULL AND le.trashed_at IS NULL)
                      OR ($2 = false AND $3 = false AND le.trashed_at IS NULL AND le.archived_at IS NULL)
                  )
                  AND (
                      $4 = 'all' OR $4 = 'trash' OR $4 = 'archived'
                      OR ($4 = 'notes' AND le.kind = 'note')
                      OR ($4 = 'user_sent' AND le.kind = 'file' AND le.origin = 'user')
                      OR ($4 = 'bot_sent' AND le.kind = 'file' AND le.origin = 'bot')
                  )
                  AND (
                      $5::text IS NULL
                      OR LOWER(le.title) LIKE $5 ESCAPE '\'
                      OR LOWER(COALESCE(le.file_name, '')) LIKE $5 ESCAPE '\'
                      OR LOWER(COALESCE(le.search_snippet, '')) LIKE $5 ESCAPE '\'
                      OR LOWER(COALESCE(b.name, '')) LIKE $5 ESCAPE '\'
                      OR EXISTS (
                          SELECT 1
                          FROM unnest(le.custom_tags) AS ct
                          WHERE LOWER(ct) LIKE $5 ESCAPE '\'
                      )
                      OR EXISTS (
                          SELECT 1
                          FROM jsonb_array_elements(le.outcome_links) AS lnk
                          INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId' AND o.owner_id = $1
                          WHERE LOWER(o.title) LIKE $5 ESCAPE '\'
                      )
                  )
                  AND (
                      cardinality($6::text[]) = 0
                      OR EXISTS (
                          SELECT 1
                          FROM jsonb_array_elements(le.outcome_links) AS lnk
                          WHERE lnk->>'outcomeId' = ANY($6)
                      )
                  )
                  AND (
                      $7::uuid IS NULL
                      OR le.bot_id = $7
                      OR EXISTS (
                          SELECT 1
                          FROM jsonb_array_elements(le.outcome_links) AS lnk
                          INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId'
                          WHERE o.lead_bot_id = $7
                      )
                  )
                  AND (
                      cardinality($8::uuid[]) = 0
                      OR le.bot_id IS NULL
                      OR NOT (le.bot_id = ANY($8::uuid[]))
                  )
            ) t
            GROUP BY tag
            ORDER BY cnt DESC, tag ASC
            LIMIT 100
            "#,
        )
        .bind(&query.owner_id)
        .bind(is_trash)
        .bind(is_archived)
        .bind(&query.scope)
        .bind(&q_pattern)
        .bind(&outcome_link_filters)
        .bind(query.bot_id)
        .bind(&effective_hidden_bot_ids)
        .fetch_all(&self.pool)
        .await?;

        let facets: Vec<LibraryTagFacet> = facet_rows
            .iter()
            .map(|r| -> Result<LibraryTagFacet, DbError> {
                let tag: String = r.try_get("tag")?;
                let kind = if tag.starts_with("sys:") {
                    "system"
                } else {
                    "custom"
                };
                Ok(LibraryTagFacet {
                    key: tag.clone(),
                    tag,
                    kind,
                    count: r.try_get("cnt")?,
                })
            })
            .collect::<Result<_, _>>()?;

        Ok(LibraryListPage {
            items,
            next_cursor,
            facets,
            scope_counts,
        })
    }

    pub async fn list_recent(
        &self,
        owner_id: &str,
        limit: i64,
    ) -> Result<Vec<LibraryEntry>, DbError> {
        self.list_recent_filtered(owner_id, limit, &[]).await
    }

    pub async fn count_recent_filtered(
        &self,
        owner_id: &str,
        hidden_bot_ids: &[Uuid],
    ) -> Result<i64, DbError> {
        let total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM library_entries
            WHERE owner_id = $1
              AND trashed_at IS NULL
              AND archived_at IS NULL
              AND last_opened_at IS NOT NULL
              AND (
                  cardinality($2::uuid[]) = 0
                  OR bot_id IS NULL
                  OR NOT (bot_id = ANY($2::uuid[]))
              )
            "#,
        )
        .bind(owner_id)
        .bind(hidden_bot_ids)
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    pub async fn list_recent_filtered(
        &self,
        owner_id: &str,
        limit: i64,
        hidden_bot_ids: &[Uuid],
    ) -> Result<Vec<LibraryEntry>, DbError> {
        let clamped = limit.clamp(1, 50);
        let rows = sqlx::query(
            r#"
            SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                   asset_sha256, file_name, mime_type, pinned, last_opened_at,
                   system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                   archived_at, archive_purge_at, created_at, updated_at
            FROM library_entries
            WHERE owner_id = $1
              AND trashed_at IS NULL
              AND archived_at IS NULL
              AND last_opened_at IS NOT NULL
              AND (
                  cardinality($3::uuid[]) = 0
                  OR bot_id IS NULL
                  OR NOT (bot_id = ANY($3::uuid[]))
              )
            ORDER BY last_opened_at DESC, id DESC
            LIMIT $2
            "#,
        )
        .bind(owner_id)
        .bind(clamped)
        .bind(hidden_bot_ids)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_entry).collect()
    }

    pub async fn update_custom_tags(
        &self,
        entry_id: Uuid,
        tags: &[String],
    ) -> Result<LibraryEntry, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE library_entries
            SET custom_tags = $2,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry_id)
        .bind(tags)
        .fetch_one(&self.pool)
        .await?;
        row_to_entry(&row)
    }

    pub async fn set_pinned(&self, entry_id: Uuid, pinned: bool) -> Result<LibraryEntry, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE library_entries
            SET pinned = $2,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry_id)
        .bind(pinned)
        .fetch_one(&self.pool)
        .await?;
        row_to_entry(&row)
    }

    pub async fn record_open(&self, entry_id: Uuid) -> Result<DateTime<Utc>, DbError> {
        let opened: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE library_entries SET last_opened_at = now() WHERE id = $1 RETURNING last_opened_at",
        )
        .bind(entry_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(opened)
    }

    pub async fn set_trashed_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        entry_id: Uuid,
        trashed: bool,
    ) -> Result<LibraryEntry, DbError> {
        Self::set_trashed_with_purge_in_tx(tx, entry_id, trashed, None).await
    }

    /// Move a library entry into or out of trash, optionally scheduling automatic permanent purge
    /// at `trash_purge_at` when `trashed == true` (always cleared when restored).
    pub async fn set_trashed_with_purge_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        entry_id: Uuid,
        trashed: bool,
        trash_purge_at: Option<DateTime<Utc>>,
    ) -> Result<LibraryEntry, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE library_entries
            SET trashed_at = CASE WHEN $2 THEN COALESCE(trashed_at, now()) ELSE NULL END,
                trash_purge_at = CASE WHEN $2 THEN $3 ELSE NULL END,
                pinned = CASE WHEN $2 THEN false ELSE pinned END,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry_id)
        .bind(trashed)
        .bind(trash_purge_at)
        .fetch_one(&mut **tx)
        .await?;
        row_to_entry(&row)
    }

    /// Synchronously move all library files belonging to a deleted bot into the "Archived" bucket
    /// and optionally schedule automatic permanent deletion at `purge_at`.
    /// Files also linked to another active bot's outcome are preserved untouched.
    pub async fn archive_bot_files_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        owner_id: &str,
        bot_id: Uuid,
        now: DateTime<Utc>,
        purge_at: Option<DateTime<Utc>>,
    ) -> Result<i64, DbError> {
        let rows = sqlx::query(
            r#"
            UPDATE library_entries le
            SET archived_at = COALESCE(le.archived_at, $3),
                archive_purge_at = CASE
                    WHEN $4::timestamptz IS NULL THEN NULL
                    ELSE COALESCE(le.archive_purge_at, $4)
                END,
                trashed_at = NULL,
                trash_purge_at = NULL,
                pinned = false,
                updated_at = $3
            WHERE le.owner_id = $1
              AND le.kind = 'file'
              AND (
                  le.bot_id = $2
                  OR EXISTS (
                      SELECT 1
                      FROM jsonb_array_elements(le.outcome_links) AS lnk
                      INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId'
                      WHERE o.lead_bot_id = $2
                  )
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM jsonb_array_elements(le.outcome_links) AS lnk
                  INNER JOIN outcomes o ON o.id::text = lnk->>'outcomeId'
                  WHERE o.lead_bot_id IS NOT NULL
                    AND o.lead_bot_id <> $2
              )
            "#,
        )
        .bind(owner_id)
        .bind(bot_id)
        .bind(now)
        .bind(purge_at)
        .execute(&mut **tx)
        .await?;
        Ok(rows.rows_affected() as i64)
    }

    /// Recompute `trash_purge_at` and `archive_purge_at` on existing trashed/archived entries
    /// whenever the user updates `StoragePolicySettings`.
    pub async fn sync_retention_deadlines(
        &self,
        trash_retention_days: Option<u32>,
        archived_retention_days: Option<u32>,
    ) -> Result<(u64, u64), DbError> {
        let mut tx = self.pool.begin().await?;

        let updated_trashed = if let Some(days) = trash_retention_days {
            sqlx::query(
                r#"
                UPDATE library_entries
                SET trash_purge_at = trashed_at + make_interval(days => $1),
                    updated_at = now()
                WHERE trashed_at IS NOT NULL
                  AND archived_at IS NULL
                "#,
            )
            .bind(days as i32)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        } else {
            sqlx::query(
                r#"
                UPDATE library_entries
                SET trash_purge_at = NULL,
                    updated_at = now()
                WHERE trashed_at IS NOT NULL
                  AND archived_at IS NULL
                  AND trash_purge_at IS NOT NULL
                "#,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected()
        };

        let updated_archived = if let Some(days) = archived_retention_days {
            sqlx::query(
                r#"
                UPDATE library_entries
                SET archive_purge_at = archived_at + make_interval(days => $1),
                    updated_at = now()
                WHERE archived_at IS NOT NULL
                "#,
            )
            .bind(days as i32)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        } else {
            sqlx::query(
                r#"
                UPDATE library_entries
                SET archive_purge_at = NULL,
                    updated_at = now()
                WHERE archived_at IS NOT NULL
                  AND archive_purge_at IS NOT NULL
                "#,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected()
        };

        tx.commit().await?;
        Ok((updated_trashed, updated_archived))
    }

    /// Permanently delete expired trashed OR archived library entries past their scheduled deadline,
    /// decrementing `assets.ref_count` and removing any resulting unreferenced `assets` rows.
    pub async fn purge_expired_trashed_entries(
        &self,
        now: DateTime<Utc>,
    ) -> Result<PurgeTrashedLibraryReport, DbError> {
        self.purge_expired_trashed_entries_with_fallback(now, None)
            .await
    }

    /// Permanently delete expired trashed or archived library entries, also applying
    /// `legacy_trash_retention_days` to pre-existing trashed rows whose `trash_purge_at` is `NULL`.
    pub async fn purge_expired_trashed_entries_with_fallback(
        &self,
        now: DateTime<Utc>,
        legacy_trash_retention_days: Option<u32>,
    ) -> Result<PurgeTrashedLibraryReport, DbError> {
        let mut tx = self.pool.begin().await?;
        let deleted_rows = sqlx::query(
            r#"
            DELETE FROM library_entries
            WHERE (
                trashed_at IS NOT NULL
                AND trash_purge_at IS NOT NULL
                AND trash_purge_at <= $1
            )
            OR (
                $2::int IS NOT NULL
                AND trashed_at IS NOT NULL
                AND archived_at IS NULL
                AND trash_purge_at IS NULL
                AND trashed_at + make_interval(days => $2) <= $1
            )
            OR (
                archived_at IS NOT NULL
                AND archive_purge_at IS NOT NULL
                AND archive_purge_at <= $1
            )
            RETURNING asset_sha256
            "#,
        )
        .bind(now)
        .bind(legacy_trash_retention_days.map(|d| d as i32))
        .fetch_all(&mut *tx)
        .await?;

        let report = Self::reclaim_assets_after_delete_in_tx(&mut tx, deleted_rows).await?;
        tx.commit().await?;
        Ok(report)
    }

    /// Permanently delete all trashed (non-archived) library entries owned by `owner_id`,
    /// decrementing `assets.ref_count` and removing any resulting unreferenced `assets` rows
    /// while preserving assets still referenced by messages, outcomes, receipts, or avatars.
    pub async fn empty_trash(&self, owner_id: &str) -> Result<PurgeTrashedLibraryReport, DbError> {
        let mut tx = self.pool.begin().await?;
        let deleted_rows = sqlx::query(
            r#"
            DELETE FROM library_entries
            WHERE owner_id = $1
              AND trashed_at IS NOT NULL
              AND archived_at IS NULL
            RETURNING asset_sha256
            "#,
        )
        .bind(owner_id)
        .fetch_all(&mut *tx)
        .await?;

        let report = Self::reclaim_assets_after_delete_in_tx(&mut tx, deleted_rows).await?;
        tx.commit().await?;
        Ok(report)
    }

    async fn reclaim_assets_after_delete_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        deleted_rows: Vec<sqlx::postgres::PgRow>,
    ) -> Result<PurgeTrashedLibraryReport, DbError> {
        let deleted_entries = deleted_rows.len() as u64;
        if deleted_entries == 0 {
            return Ok(PurgeTrashedLibraryReport::default());
        }

        let mut sha_counts: BTreeMap<String, i32> = BTreeMap::new();
        for row in deleted_rows {
            if let Some(sha) = row.try_get::<Option<String>, _>("asset_sha256")? {
                *sha_counts.entry(sha).or_insert(0) += 1;
            }
        }

        let mut deleted_asset_paths = Vec::new();
        for (sha, dec) in sha_counts {
            sqlx::query(
                "UPDATE assets SET ref_count = GREATEST(ref_count - $2, 0) WHERE sha256 = $1",
            )
            .bind(&sha)
            .bind(dec)
            .execute(&mut **tx)
            .await?;

            if let Some(storage_path) = sqlx::query_scalar::<_, String>(
                r#"
                DELETE FROM assets a
                WHERE a.sha256 = $1
                  AND NOT EXISTS (SELECT 1 FROM library_entries le WHERE le.asset_sha256 = a.sha256)
                  AND NOT EXISTS (SELECT 1 FROM outcome_outputs oo WHERE oo.asset_sha256 = a.sha256)
                  AND NOT EXISTS (SELECT 1 FROM users u WHERE u.avatar_sha256 = a.sha256)
                  AND NOT EXISTS (SELECT 1 FROM channels ch WHERE ch.avatar_path = a.sha256)
                  AND NOT EXISTS (SELECT 1 FROM bots b WHERE b.preferences->>'avatarAssetSha256' = a.sha256)
                  AND NOT EXISTS (
                      SELECT 1
                      FROM outcome_human_receipts ohr
                      WHERE jsonb_typeof(ohr.asset_refs) = 'array'
                        AND EXISTS (
                            SELECT 1
                            FROM jsonb_array_elements_text(ohr.asset_refs) elem
                            WHERE elem = a.sha256
                               OR elem = ('asset:' || a.sha256)
                        )
                  )
                  AND NOT EXISTS (
                      SELECT 1
                      FROM channel_messages cm
                      WHERE jsonb_typeof(cm.metadata->'attachments') = 'array'
                        AND EXISTS (
                            SELECT 1
                            FROM jsonb_array_elements(cm.metadata->'attachments') att
                            WHERE att->>'sha256' = a.sha256
                               OR att->>'assetRef' = ('asset:' || a.sha256)
                        )
                  )
                RETURNING a.storage_path
                "#,
            )
            .bind(&sha)
            .fetch_optional(&mut **tx)
            .await?
            {
                deleted_asset_paths.push(storage_path);
            }
        }

        Ok(PurgeTrashedLibraryReport {
            deleted_entries,
            deleted_asset_paths,
        })
    }

    /// Permanently delete a trashed (non-archived) library entry owned by `owner_id`,
    /// decrementing `assets.ref_count` and reclaiming any resulting unreferenced `assets` rows
    /// while preserving assets still referenced by messages, outcomes, receipts, or avatars.
    pub async fn hard_delete_trashed_entry(
        &self,
        owner_id: &str,
        entry_id: Uuid,
    ) -> Result<PurgeTrashedLibraryReport, DbError> {
        let entry = self
            .get_entry(entry_id)
            .await?
            .ok_or_else(|| DbError::Core(OutcomeErrors::library_entry_not_found()))?;
        if entry.owner_id != owner_id {
            return Err(DbError::Core(OutcomeErrors::library_entry_not_found()));
        }
        if entry.archived_at.is_some() {
            return Err(DbError::Core(OutcomeErrors::library_entry_archived()));
        }
        if entry.trashed_at.is_none() {
            return Err(DbError::Core(OutcomeErrors::library_delete_not_allowed()));
        }
        let mut tx = self.pool.begin().await?;
        let deleted_rows = sqlx::query(
            r#"
            DELETE FROM library_entries
            WHERE id = $1
              AND owner_id = $2
              AND trashed_at IS NOT NULL
              AND archived_at IS NULL
            RETURNING asset_sha256
            "#,
        )
        .bind(entry_id)
        .bind(owner_id)
        .fetch_all(&mut *tx)
        .await?;
        let report = Self::reclaim_assets_after_delete_in_tx(&mut tx, deleted_rows).await?;
        tx.commit().await?;
        Ok(report)
    }

    pub async fn add_manual_link(
        &self,
        entry_id: Uuid,
        outcome_id: Uuid,
    ) -> Result<LibraryEntry, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                   asset_sha256, file_name, mime_type, pinned, last_opened_at,
                   system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                   archived_at, archive_purge_at, created_at, updated_at
            FROM library_entries
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(entry_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DbError::Core(OutcomeErrors::library_entry_not_found()))?;
        let entry = row_to_entry(&row)?;

        let added = serde_json::json!([{
            "outcomeId": outcome_id,
            "relation": OutcomeLinkRelation::Manual.as_str(),
        }]);
        let merged = merge_outcome_links(&entry.outcome_links, &added);
        let mut sys_tags = entry.system_tags.clone();
        if !sys_tags.iter().any(|t| t == SYS_TAG_LINKED) {
            sys_tags.push(SYS_TAG_LINKED.to_owned());
            sys_tags.sort();
        }

        let updated = sqlx::query(
            r#"
            UPDATE library_entries
            SET outcome_links = $2,
                system_tags = $3,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry_id)
        .bind(&merged)
        .bind(&sys_tags)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_entry(&updated)
    }

    /// Remove ONLY `relation = manual` links for `outcome_id`; reject removing system links with `409 library_system_link_locked`.
    pub async fn remove_manual_link(
        &self,
        entry_id: Uuid,
        outcome_id: Uuid,
    ) -> Result<LibraryEntry, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                   asset_sha256, file_name, mime_type, pinned, last_opened_at,
                   system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                   archived_at, archive_purge_at, created_at, updated_at
            FROM library_entries
            WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(entry_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| DbError::Core(OutcomeErrors::library_entry_not_found()))?;
        let entry = row_to_entry(&row)?;

        let links: Vec<LibraryOutcomeLink> =
            serde_json::from_value(entry.outcome_links.clone()).unwrap_or_default();
        let has_system_link = links
            .iter()
            .any(|l| l.outcome_id == outcome_id && !l.relation.is_removable_manually());
        let has_manual_link = links
            .iter()
            .any(|l| l.outcome_id == outcome_id && l.relation.is_removable_manually());

        if has_system_link && !has_manual_link {
            return Err(DbError::Core(OutcomeErrors::library_system_link_locked()));
        }

        let remaining: Vec<LibraryOutcomeLink> = links
            .into_iter()
            .filter(|l| !(l.outcome_id == outcome_id && l.relation.is_removable_manually()))
            .collect();

        let mut sys_tags = entry.system_tags.clone();
        if remaining.is_empty() {
            sys_tags.retain(|t| t != SYS_TAG_LINKED);
        }

        let remaining_json = serde_json::to_value(&remaining)?;
        let updated = sqlx::query(
            r#"
            UPDATE library_entries
            SET outcome_links = $2,
                system_tags = $3,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry_id)
        .bind(&remaining_json)
        .bind(&sys_tags)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row_to_entry(&updated)
    }

    pub async fn set_entry_asset_sha256(
        &self,
        entry_id: Uuid,
        asset_sha256: &str,
    ) -> Result<LibraryEntry, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE library_entries
            SET asset_sha256 = $2,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, bot_id, kind, source_kind, origin, dedupe_key, title, search_snippet,
                      asset_sha256, file_name, mime_type, pinned, last_opened_at,
                      system_tags, custom_tags, outcome_links, trashed_at, trash_purge_at,
                      archived_at, archive_purge_at, created_at, updated_at
            "#,
        )
        .bind(entry_id)
        .bind(asset_sha256)
        .fetch_one(&self.pool)
        .await?;
        row_to_entry(&row)
    }
}

/// Merge two JSONB `outcome_links` arrays deduplicating by `(outcomeId, relation)`.
fn merge_outcome_links(existing: &Value, incoming: &Value) -> Value {
    let mut map: BTreeMap<(Uuid, String), LibraryOutcomeLink> = BTreeMap::new();
    for src in [existing, incoming] {
        if let Ok(list) = serde_json::from_value::<Vec<LibraryOutcomeLink>>(src.clone()) {
            for item in list {
                map.insert((item.outcome_id, item.relation.as_str().to_owned()), item);
            }
        }
    }
    let merged: Vec<LibraryOutcomeLink> = map.into_values().collect();
    serde_json::to_value(merged).unwrap_or_else(|_| serde_json::json!([]))
}

fn row_to_entry(r: &sqlx::postgres::PgRow) -> Result<LibraryEntry, DbError> {
    Ok(LibraryEntry {
        id: r.try_get("id")?,
        owner_id: r.try_get("owner_id")?,
        bot_id: r.try_get("bot_id")?,
        kind: r.try_get::<String, _>("kind")?.parse()?,
        source_kind: r.try_get("source_kind")?,
        origin: r.try_get::<String, _>("origin")?.parse()?,
        dedupe_key: r.try_get("dedupe_key")?,
        title: r.try_get("title")?,
        search_snippet: r.try_get("search_snippet")?,
        asset_sha256: r.try_get("asset_sha256")?,
        file_name: r.try_get("file_name")?,
        mime_type: r.try_get("mime_type")?,
        pinned: r.try_get("pinned")?,
        last_opened_at: r.try_get("last_opened_at")?,
        system_tags: r.try_get("system_tags")?,
        custom_tags: r.try_get("custom_tags")?,
        outcome_links: r.try_get("outcome_links")?,
        trashed_at: r.try_get("trashed_at")?,
        trash_purge_at: r.try_get("trash_purge_at")?,
        archived_at: r.try_get("archived_at")?,
        archive_purge_at: r.try_get("archive_purge_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
