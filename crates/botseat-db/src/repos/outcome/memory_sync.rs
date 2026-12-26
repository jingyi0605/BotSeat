//! Shared-memory synchronization for `kind = note` Outcomes (`FP-038` Req 1.4)
//! and Materials Space (`library_entries`) indexing for notes & attachments (`FP-045` Req 8.2).

use crate::{DbError, LibraryRepo};
use botseat_core::enums::{LibraryEntryKind, LibraryOrigin, OutcomeKind};
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::library::{LibraryOutcomeLink, OutcomeLinkRelation, derive_library_system_tags};
use botseat_core::models::{LibraryEntry, Outcome};
use botseat_core::outcome::build_note_memory_summary;
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

/// Retire only the note projection on conversion. Attachments and the Outcome stay available.
pub async fn retire_note_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    outcome: &Outcome,
) -> Result<(), DbError> {
    sqlx::query("UPDATE library_entries SET trashed_at = now(), updated_at = now(), pinned = false
        WHERE owner_id = $1 AND source_kind = 'outcome_note' AND dedupe_key = $2 AND trashed_at IS NULL")
        .bind(&outcome.owner_id).bind(format!("note:{}", outcome.id)).execute(&mut **tx).await?;
    revoke_note_memory(tx, outcome).await
}

async fn revoke_note_memory(
    tx: &mut Transaction<'_, Postgres>,
    outcome: &Outcome,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
            UPDATE memory_facts
            SET deleted_at = COALESCE(deleted_at, now()),
                updated_at = now()
            WHERE source_outcome_id = $1
              AND namespace = 'user:notes'
              AND scope = 'user'
            "#,
    )
    .bind(outcome.id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Sync a `kind = note` Outcome to `memory_facts(scope = 'user', namespace = 'user:notes', tier = 'note')`.
/// - Only writes a bounded summary (<= 500 chars) with `source_outcome_id = outcome.id` (never copies long body).
/// - Revokes (sets `deleted_at = now()`) when `syncToMemory` is off, archived, or cancelled.
/// - Rebuilds (`deleted_at = NULL`) when unarchived back to `active`.
pub async fn sync_note_memory_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    outcome: &Outcome,
) -> Result<(), DbError> {
    if outcome.kind != OutcomeKind::Note {
        return Ok(());
    }

    let sync_enabled = outcome
        .metadata
        .get("syncToMemory")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_active = outcome.status == "active" && outcome.archived_at.is_none();

    if !sync_enabled || !is_active {
        return revoke_note_memory(tx, outcome).await;
    }

    let body = outcome
        .metadata
        .get("description")
        .and_then(Value::as_str)
        .or(outcome.summary.as_deref());
    let summary = build_note_memory_summary(&outcome.title, body);
    let fact_hash = sha256_hex(summary.as_bytes());
    let logical_id = format!("note:{}", outcome.id);

    let existing_id: Option<uuid::Uuid> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM memory_facts
        WHERE source_outcome_id = $1
          AND namespace = 'user:notes'
          AND scope = 'user'
        LIMIT 1
        "#,
    )
    .bind(outcome.id)
    .fetch_optional(&mut **tx)
    .await?;

    if let Some(fid) = existing_id {
        sqlx::query(
            r#"
            UPDATE memory_facts
            SET fact = $2,
                fact_hash = $3,
                deleted_at = NULL,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(fid)
        .bind(&summary)
        .bind(&fact_hash)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            r#"
            INSERT INTO memory_facts (
                id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                fact, fact_hash, logical_id, source_ordinal, importance, origin,
                source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            )
            VALUES (
                $1, NULL, $2, 'user:notes', 'user', 'note', 'personal_private',
                $3, $4, $5, 0, 0.7, 'outcome_note',
                $6, 1, NULL, now(), now()
            )
            "#,
        )
        .bind(new_uuid_v7())
        .bind(&outcome.owner_id)
        .bind(&summary)
        .bind(&fact_hash)
        .bind(&logical_id)
        .bind(outcome.id)
        .execute(&mut **tx)
        .await?;
    }

    // Increment user:notes memory revision counter
    sqlx::query(
        r#"
        INSERT INTO memory_revisions (scope, revision, updated_at)
        VALUES ('user:notes', 1, now())
        ON CONFLICT (scope) DO UPDATE SET
            revision = memory_revisions.revision + 1,
            updated_at = now()
        "#,
    )
    .execute(&mut **tx)
    .await?;

    Ok(())
}

/// Keep `library_entries` metadata index synchronized for `kind = note` Outcomes (never copies full body).
pub async fn sync_note_library_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    outcome: &Outcome,
) -> Result<(), DbError> {
    if outcome.kind != OutcomeKind::Note {
        return Ok(());
    }
    let now = Utc::now();
    let snippet = outcome
        .metadata
        .get("description")
        .and_then(Value::as_str)
        .or(outcome.summary.as_deref())
        .map(|s| botseat_core::outcome::truncate_chars(s.trim(), 240));
    let trashed_at = if outcome.status == "archived"
        || outcome.status == "cancelled"
        || outcome.archived_at.is_some()
    {
        Some(outcome.archived_at.unwrap_or(now))
    } else {
        None
    };

    let links = serde_json::to_value(vec![LibraryOutcomeLink {
        outcome_id: outcome.id,
        relation: OutcomeLinkRelation::SelfLink,
    }])
    .unwrap_or_else(|_| json!([]));

    let sys_tags = derive_library_system_tags(None, None, "outcome_note", true);
    let custom_tags: Vec<String> = outcome
        .metadata
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let entry = LibraryEntry {
        id: new_uuid_v7(),
        owner_id: outcome.owner_id.clone(),
        bot_id: outcome.lead_bot_id,
        kind: LibraryEntryKind::Note,
        source_kind: "outcome_note".to_owned(),
        origin: LibraryOrigin::User,
        dedupe_key: Some(format!("note:{}", outcome.id)),
        title: outcome.title.clone(),
        search_snippet: snippet,
        asset_sha256: None,
        file_name: None,
        mime_type: None,
        pinned: false,
        last_opened_at: None,
        system_tags: sys_tags,
        custom_tags,
        outcome_links: links,
        trashed_at,
        trash_purge_at: None,
        archived_at: None,
        archive_purge_at: None,
        created_at: outcome.created_at,
        updated_at: now,
    };

    let _ = LibraryRepo::upsert_or_merge_in_tx(tx, &entry).await?;
    Ok(())
}

/// Index any `attachments` mounted on an Outcome into `library_entries` (`source_kind = outcome_attachment`).
pub async fn sync_outcome_attachments_library_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    outcome: &Outcome,
) -> Result<(), DbError> {
    let Some(atts) = outcome
        .metadata
        .get("attachments")
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    let now = Utc::now();
    for att in atts {
        let sha = att.get("sha256").and_then(Value::as_str).or_else(|| {
            att.get("assetRef")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("asset:"))
        });
        let Some(sha256) = sha else {
            continue;
        };
        if sha256.len() != 64 {
            continue;
        }
        let exists: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM assets WHERE sha256 = $1")
                .bind(sha256)
                .fetch_optional(&mut **tx)
                .await?;
        if exists.is_none() {
            continue;
        }
        let file_name = att
            .get("fileName")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mime_type = att
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let title = file_name
            .clone()
            .unwrap_or_else(|| format!("Attachment {}", &sha256[..8]));
        let sys_tags = derive_library_system_tags(
            mime_type.as_deref(),
            file_name.as_deref(),
            "outcome_attachment",
            true,
        );
        let links = serde_json::to_value(vec![LibraryOutcomeLink {
            outcome_id: outcome.id,
            relation: OutcomeLinkRelation::Attachment,
        }])
        .unwrap_or_else(|_| json!([]));

        let entry = LibraryEntry {
            id: new_uuid_v7(),
            owner_id: outcome.owner_id.clone(),
            bot_id: outcome.lead_bot_id,
            kind: LibraryEntryKind::File,
            source_kind: "outcome_attachment".to_owned(),
            origin: LibraryOrigin::User,
            dedupe_key: None,
            title,
            search_snippet: None,
            asset_sha256: Some(sha256.to_owned()),
            file_name,
            mime_type,
            pinned: false,
            last_opened_at: None,
            system_tags: sys_tags,
            custom_tags: Vec::new(),
            outcome_links: links,
            trashed_at: None,
            trash_purge_at: None,
            archived_at: None,
            archive_purge_at: None,
            created_at: now,
            updated_at: now,
        };
        let _ = LibraryRepo::upsert_or_merge_in_tx(tx, &entry).await?;
    }
    Ok(())
}
