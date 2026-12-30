//! Portable Archive v1: lossless snapshot export (v2 83-table & legacy v1 119-model adapter),
//! per-file JSONL & asset SHA-256 verification, workspace digest, companion volume inventory,
//! atomic transactional import, same-key / re-encryption secret rotation, and sequence HWM reset.

pub mod legacy_crypto;
pub mod legacy_providers;
pub mod legacy_v1;
pub mod restore;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use botseat_core::enums::ArchiveSourceKind;
use botseat_core::ids::sha256_hex;
use botseat_core::models::{
    AssetDigest, CompanionVolume, JsonlFileDigest, PortableArchiveManifest,
};
use chrono::Utc;
use ring::digest::{Context as Sha256Context, SHA256};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use crate::crypto::{decrypt_secret, encrypt_secret, encryption_key_fingerprint, reencrypt_secret};
use crate::error::DbError;

/// Current supported Portable Archive format schema version.
pub const PORTABLE_ARCHIVE_SCHEMA_VERSION: u32 = 1;

/// Exact FK parent-before-child topological ordering of all 83 physical PG17 tables.
pub const TOPOLOGICAL_TABLE_ORDER: &[&str] = &[
    // Domain 1
    "users",
    "sessions",
    "system_settings",
    "inference_providers",
    "idempotency_keys",
    "notification_presences",
    // Domain 5 root (referenced by outputs & library_entries)
    "assets",
    // Domain 2
    "bots",
    "bot_identity_revisions",
    "bot_todo_items",
    "memory_facts",
    "memory_revisions",
    "memory_snapshots",
    "memory_curations",
    "saved_skills",
    // Domain 3
    "channels",
    "channel_members",
    "channel_messages",
    "channel_notifications",
    "channel_rounds",
    "channel_deliveries",
    "channel_read_states",
    "group_goals",
    "group_tasks",
    "group_task_requests",
    // Domain 4
    "context_sessions",
    "runs",
    "run_items",
    "run_side_effects",
    "automation_results",
    "bot_run_leases",
    "retired_agents",
    "bot_tasks",
    "subagents",
    "subagent_messages",
    "events",
    "job_queue",
    "outbox_deliveries",
    "push_devices",
    // Domain 5 (remaining 14 tables)
    "outcomes",
    "outcome_threads",
    "outcome_thread_turns",
    "outcome_contract_revisions",
    "outcome_criteria",
    "outcome_work_items",
    "outcome_human_action_cards",
    "outcome_human_receipts",
    "outcome_outputs",
    "outcome_evidence",
    "outcome_reviews",
    "outcome_decisions",
    "outcome_auto_accept_rules",
    "library_entries",
    // Domain 6
    "routines",
    "routine_revisions",
    "routine_executions",
    "automation_webhooks",
    "calendar_feeds",
    "calendar_sync_accounts",
    "search_documents",
    // Domain 7
    "plugin_sources",
    "plugin_installations",
    "plugin_drafts",
    "plugin_connections",
    "plugin_storage_bot_grants",
    "plugin_invocations",
    "plugin_work_items",
    "plugin_activities",
    "external_messaging_bindings",
    "external_channel_mappings",
    "external_message_receipts",
    "external_outbound_deliveries",
    "approval_requests",
    "routine_credential_grants",
    "process_secrets",
    // Domain 8
    "voice_sessions",
    "voice_turns",
    "computers",
    "host_machines",
    "host_machine_grants",
    "model_usage_records",
    "bot_handovers",
    "enterprise_channel_bindings",
    "enterprise_delegations",
    "enterprise_delegation_rules",
    "enterprise_collab_events",
    "enterprise_assets",
];

/// Encrypted BYTEA columns requiring key verification or re-encryption during import.
fn encrypted_columns_for_table(table: &str) -> &'static [&'static str] {
    match table {
        "inference_providers" => &["credentials_enc"],
        "automation_webhooks" => &["secret_enc"],
        "plugin_connections" => &["secrets_enc"],
        "process_secrets" => &["secret_enc"],
        "computers" => &["control_token_enc"],
        "push_devices" => &["payload_key_enc"],
        _ => &[],
    }
}

/// Options controlling `Portable Archive v1` export.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub auth_secret: Vec<u8>,
    /// Optional OutcomeGo `BOTSEAT_CONTROL_TOKEN` used to decrypt legacy `ApnsSettings`.
    pub control_token: Option<Vec<u8>>,
    pub asset_root: Option<PathBuf>,
    /// Optional OutcomeGo `agent-data` root (contains `transcription.json` and agent attachments).
    pub agent_data_root: Option<PathBuf>,
    /// Optional OutcomeGo `/home/box/.pi/agent` dir (contains `auth.json`, `models.json`).
    pub pi_agent_dir: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub companion_volumes: Vec<CompanionVolume>,
}

/// Options controlling `Portable Archive v1` import.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Target instance's `BOTSEAT_AUTH_SECRET`.
    pub target_auth_secret: Vec<u8>,
    /// Optional source `BOTSEAT_AUTH_SECRET` (equivalent to `--source-secret-stdin`)
    /// used to decrypt and re-encrypt encrypted columns under `target_auth_secret`.
    pub source_auth_secret: Option<Vec<u8>>,
    /// Target directory where content-addressed assets are restored.
    pub asset_root: PathBuf,
}

/// Summary returned by `PortableArchive::export_*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSummary {
    pub manifest: PortableArchiveManifest,
    pub total_records: u64,
}

/// Summary returned by `PortableArchive::import_into`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSummary {
    pub tables_imported: usize,
    pub total_records: u64,
    pub assets_imported: usize,
    pub reencrypted_fields: usize,
    pub max_event_sequence: i64,
}

/// Verify that a restored `/workspace` directory matches the `workspace_digest` recorded in `manifest.json`.
pub async fn verify_workspace_digest(
    manifest: &PortableArchiveManifest,
    workspace_root: &Path,
) -> Result<bool, DbError> {
    let Some(expected) = manifest.workspace_digest.as_deref() else {
        return Ok(false);
    };
    let actual = hash_directory_tree(workspace_root).await?;
    Ok(actual == expected)
}

/// Entrypoint for Portable Archive v1 export and import operations.
pub struct PortableArchive;

impl PortableArchive {
    /// Export a BotSeat v2 (83-table) PostgreSQL 17 database into a Portable Archive v1 directory
    /// inside a consistent `REPEATABLE READ` read-only snapshot transaction.
    pub async fn export_from_v2(
        pool: &PgPool,
        archive_dir: &Path,
        opts: &ExportOptions,
    ) -> Result<ExportSummary, DbError> {
        let data_dir = archive_dir.join("data");
        let assets_out_dir = archive_dir.join("assets");
        tokio::fs::create_dir_all(&data_dir).await?;
        tokio::fs::create_dir_all(&assets_out_dir).await?;

        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;

        let snapshot_txid: String = sqlx::query_scalar("SELECT pg_current_snapshot()::text")
            .fetch_one(&mut *tx)
            .await?;

        let mut jsonl_files = Vec::new();
        let mut total_records = 0u64;

        for &table in TOPOLOGICAL_TABLE_ORDER {
            let query = match table {
                "channel_messages" | "channel_notifications" | "events" => {
                    format!(
                        "SELECT to_jsonb(t) AS row_json FROM public.{table} AS t ORDER BY sequence ASC"
                    )
                }
                "group_tasks" => {
                    // Recursive CTE guarantees strict parent-before-child order for 3+ nesting depths.
                    r#"
                    WITH RECURSIVE tree AS (
                        SELECT gt.*, 0 AS depth
                        FROM public.group_tasks gt
                        WHERE gt.parent_id IS NULL
                        UNION ALL
                        SELECT c.*, p.depth + 1 AS depth
                        FROM public.group_tasks c
                        JOIN tree p ON c.parent_id = p.id
                    )
                    SELECT (to_jsonb(tree) - 'depth') AS row_json
                    FROM tree
                    ORDER BY depth ASC, number ASC, id ASC
                    "#
                    .to_owned()
                }
                _ => format!("SELECT to_jsonb(t) AS row_json FROM public.{table} AS t"),
            };
            let rows = sqlx::query(&query).fetch_all(&mut *tx).await?;

            let mut buf = Vec::new();
            for r in &rows {
                let mut val: Value = r.try_get("row_json")?;
                // Strip generated column `tsv` from search_documents before serializing.
                if table == "search_documents"
                    && let Some(obj) = val.as_object_mut()
                {
                    obj.remove("tsv");
                }
                // Spec 013.2 (`m6`): never serialize personal Messages auto-send flags or recipient
                // allowlist PII into exported Portable Archive JSONL snapshots (import also resets).
                if table == "host_machines"
                    && let Some(obj) = val.as_object_mut()
                {
                    obj.insert(
                        "messages_send_without_asking".to_owned(),
                        Value::Bool(false),
                    );
                    obj.insert(
                        "messages_allowed_recipients".to_owned(),
                        Value::Array(Vec::new()),
                    );
                }
                // Spec 010.8: Portable Archive MUST NEVER export live personal Slack session
                // credentials (`secrets_enc`) or session identity/health state. Strip them on
                // export so archive files contain zero Slack session tokens.
                if table == "plugin_connections"
                    && let Some(obj) = val.as_object_mut()
                    && obj
                        .get("plugin_key")
                        .and_then(Value::as_str)
                        .is_some_and(|pk| pk == "slack-stealth")
                {
                    obj.insert("secrets_enc".to_owned(), Value::Null);
                    obj.insert("status".to_owned(), Value::String("needs_auth".to_owned()));
                    obj.insert("device_link_state".to_owned(), Value::Null);
                    obj.insert("poll_lease_owner".to_owned(), Value::Null);
                    obj.insert("poll_lease_expires_at".to_owned(), Value::Null);
                    if let Some(cfg) = obj.get_mut("config").and_then(Value::as_object_mut) {
                        for k in [
                            "event_cursor",
                            "sessionHealth",
                            "sessionExpiredReason",
                            "sessionExpiredAt",
                            "teamId",
                            "workspaceName",
                            "userId",
                            "userName",
                            "workspaceDomain",
                            "lastVerifiedAt",
                            "authMethod",
                        ] {
                            cfg.remove(k);
                        }
                    }
                }
                let line = serde_json::to_string(&val)?;
                buf.extend_from_slice(line.as_bytes());
                buf.push(b'\n');
            }

            let rel_path = format!("data/{table}.jsonl");
            let file_path = archive_dir.join(&rel_path);
            tokio::fs::write(&file_path, &buf).await?;

            let count = rows.len() as u64;
            total_records += count;
            jsonl_files.push(JsonlFileDigest {
                table: table.to_owned(),
                path: rel_path,
                sha256: sha256_hex(&buf),
                record_count: count,
            });
        }

        // Collect content-addressed asset records inside the same consistent snapshot.
        let asset_rows = sqlx::query(
            "SELECT sha256, storage_path, byte_size FROM public.assets ORDER BY sha256 ASC",
        )
        .fetch_all(&mut *tx)
        .await?;
        let asset_entries: Vec<(String, String, i64)> = asset_rows
            .iter()
            .map(|r| {
                Ok((
                    r.try_get("sha256")?,
                    r.try_get("storage_path")?,
                    r.try_get("byte_size")?,
                ))
            })
            .collect::<Result<_, DbError>>()?;

        tx.commit().await?;

        let assets = export_assets_from_entries(
            &asset_entries,
            opts.asset_root.as_deref(),
            opts.agent_data_root.as_deref(),
            None,
            &assets_out_dir,
        )
        .await?;
        let workspace_digest = match opts.workspace_root.as_deref() {
            Some(ws) => Some(hash_directory_tree(ws).await?),
            None => None,
        };

        let manifest = PortableArchiveManifest {
            schema_version: PORTABLE_ARCHIVE_SCHEMA_VERSION,
            exported_at: Utc::now(),
            source_kind: ArchiveSourceKind::BotseatV2,
            snapshot_txid,
            encryption_key_fingerprint: encryption_key_fingerprint(&opts.auth_secret)?,
            jsonl_files,
            assets,
            workspace_digest,
            companion_volumes: opts.companion_volumes.clone(),
        };

        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        tokio::fs::write(archive_dir.join("manifest.json"), &manifest_bytes).await?;

        Ok(ExportSummary {
            manifest,
            total_records,
        })
    }

    /// Export from a legacy v1 (Prisma-style 119-model) PostgreSQL 17 database into canonical
    /// Portable Archive v1 JSONL files targeting the 83-table schema (`source_kind = "botseat_v1"`).
    pub async fn export_from_legacy_v1(
        pool: &PgPool,
        archive_dir: &Path,
        opts: &ExportOptions,
    ) -> Result<ExportSummary, DbError> {
        legacy_v1::export_legacy_v1(pool, archive_dir, opts).await
    }

    /// Validate all checksums, decrypt/re-encrypt encrypted columns, import all tables in FK
    /// topological order inside a single atomic PostgreSQL transaction, verify per-table row counts
    /// before commit, reset sequence high-water marks, and persist verified assets into `opts.asset_root`.
    pub async fn import_into(
        pool: &PgPool,
        archive_dir: &Path,
        opts: &ImportOptions,
    ) -> Result<ImportSummary, DbError> {
        let mut tx = pool.begin().await?;
        let summary = Self::import_in_transaction(&mut tx, archive_dir, opts).await?;
        tx.commit().await?;
        Ok(summary)
    }

    /// Allow first-run setup to serialize with owner creation and stage files before commit.
    pub async fn import_in_transaction(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        archive_dir: &Path,
        opts: &ImportOptions,
    ) -> Result<ImportSummary, DbError> {
        Self::import_in_transaction_inner(tx, archive_dir, opts, false, |_, _, _| {}).await
    }

    /// Import inside an existing transaction while preserving the target server's `computers`
    /// table (skipping `data/computers.jsonl` from the archive so source cloud-computer endpoints
    /// such as OutcomeGo's internal `http://computer:8790` never overwrite target cloud computers).
    pub async fn import_in_transaction_preserving_computers(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        archive_dir: &Path,
        opts: &ImportOptions,
    ) -> Result<ImportSummary, DbError> {
        Self::import_in_transaction_inner(tx, archive_dir, opts, true, |_, _, _| {}).await
    }

    /// Same as [`Self::import_in_transaction_preserving_computers`], reporting fine-grained
    /// verification, per-table bulk insert, and asset restore progress.
    pub async fn import_in_transaction_preserving_computers_with_progress<F>(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        archive_dir: &Path,
        opts: &ImportOptions,
        on_progress: F,
    ) -> Result<ImportSummary, DbError>
    where
        F: FnMut(f64, &str, String),
    {
        Self::import_in_transaction_inner(tx, archive_dir, opts, true, on_progress).await
    }

    /// Import a Portable Archive v1 directory inside an existing PostgreSQL transaction using
    /// batched `jsonb_populate_recordset` bulk inserts (up to 1000 rows / 4 MiB per statement),
    /// invoking `on_progress(percent, phase_or_table, message)` as verification, bulk table
    /// inserts, and asset writes advance.
    pub async fn import_in_transaction_with_progress<F>(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        archive_dir: &Path,
        opts: &ImportOptions,
        on_progress: F,
    ) -> Result<ImportSummary, DbError>
    where
        F: FnMut(f64, &str, String),
    {
        Self::import_in_transaction_inner(tx, archive_dir, opts, false, on_progress).await
    }

    async fn import_in_transaction_inner<F>(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        archive_dir: &Path,
        opts: &ImportOptions,
        preserve_target_computers: bool,
        mut on_progress: F,
    ) -> Result<ImportSummary, DbError>
    where
        F: FnMut(f64, &str, String),
    {
        let manifest_bytes = tokio::fs::read(archive_dir.join("manifest.json")).await?;
        let manifest: PortableArchiveManifest = serde_json::from_slice(&manifest_bytes)?;

        if manifest.schema_version != PORTABLE_ARCHIVE_SCHEMA_VERSION {
            return Err(DbError::archive(
                "unsupported_archive_version",
                format!(
                    "Unsupported Portable Archive schema_version {} (expected {})",
                    manifest.schema_version, PORTABLE_ARCHIVE_SCHEMA_VERSION
                ),
            ));
        }

        // Verify encryption key fingerprint consistency before touching the database.
        let expected_source_fp = match &opts.source_auth_secret {
            Some(src) => encryption_key_fingerprint(src)?,
            None => encryption_key_fingerprint(&opts.target_auth_secret)?,
        };
        if manifest.encryption_key_fingerprint != expected_source_fp {
            return Err(DbError::archive(
                "encryption_key_mismatch",
                "Archive encryption_key_fingerprint does not match provided auth secret; pass source_auth_secret (--source-secret-stdin) to re-encrypt",
            ));
        }

        // Step 1: Stream-verify every JSONL file's SHA-256, UTF-8 validity, and exact line count
        // upfront without holding hundreds of megabytes of parsed JSON ASTs in RAM simultaneously.
        on_progress(
            2.0,
            "verify",
            format!(
                "Verifying {} table snapshots and {} assets",
                manifest.jsonl_files.len(),
                manifest.assets.len()
            ),
        );
        let mut verified_tables: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
        let total_jsonl_files = manifest.jsonl_files.len().max(1);
        for (file_idx, entry) in manifest.jsonl_files.iter().enumerate() {
            if !TOPOLOGICAL_TABLE_ORDER.contains(&entry.table.as_str()) {
                return Err(DbError::archive(
                    "unknown_archive_table",
                    format!("Unknown table '{}' listed in manifest", entry.table),
                ));
            }
            let file_path = archive_dir.join(&entry.path);
            let fp_clone = file_path.clone();
            let entry_path = entry.path.clone();
            let expected_sha = entry.sha256.clone();
            let expected_count = entry.record_count;
            tokio::task::spawn_blocking(move || {
                verify_jsonl_file_streaming(&fp_clone, &entry_path, &expected_sha, expected_count)
            })
            .await
            .map_err(|e| {
                DbError::archive("verify_task_failed", format!("Verify panicked: {e}"))
            })??;
            verified_tables.insert(entry.table.clone(), (file_path, entry.record_count));
            if (file_idx + 1) % 10 == 0 || file_idx + 1 == manifest.jsonl_files.len() {
                let pct = 2.0 + 8.0 * ((file_idx + 1) as f64 / total_jsonl_files as f64);
                on_progress(
                    pct,
                    "verify",
                    format!(
                        "Verified {}/{} table files",
                        file_idx + 1,
                        manifest.jsonl_files.len()
                    ),
                );
            }
        }

        // Step 2: Stream-verify every asset file's SHA-256 and byte size before starting DB writes
        // without holding hundreds of megabytes of asset blobs in RAM.
        let mut verified_asset_files: Vec<(String, PathBuf)> =
            Vec::with_capacity(manifest.assets.len());
        let total_assets = manifest.assets.len();
        for (asset_idx, asset) in manifest.assets.iter().enumerate() {
            let asset_file = archive_dir.join("assets").join(&asset.sha256);
            let af_clone = asset_file.clone();
            let sha_clone = asset.sha256.clone();
            let expected_size = asset.byte_size;
            tokio::task::spawn_blocking(move || {
                verify_asset_file_streaming(&af_clone, &sha_clone, expected_size)
            })
            .await
            .map_err(|e| {
                DbError::archive("verify_task_failed", format!("Verify panicked: {e}"))
            })??;
            verified_asset_files.push((asset.sha256.clone(), asset_file));
            if total_assets > 0 && ((asset_idx + 1) % 50 == 0 || asset_idx + 1 == total_assets) {
                let pct = 10.0 + 5.0 * ((asset_idx + 1) as f64 / total_assets as f64);
                on_progress(
                    pct,
                    "verify",
                    format!("Verified {}/{} assets", asset_idx + 1, total_assets),
                );
            }
        }

        // Step 3: Single atomic PostgreSQL transaction importing all tables in FK topological order
        // using zero-clone streaming batched `jsonb_populate_recordset` bulk inserts.
        let planned_total_records: u64 = TOPOLOGICAL_TABLE_ORDER
            .iter()
            .filter(|&&t| {
                !((manifest.source_kind == ArchiveSourceKind::BotseatV1 && t == "sessions")
                    || (preserve_target_computers && t == "computers"))
            })
            .filter_map(|&t| verified_tables.get(t).map(|(_, count)| *count))
            .sum();
        let mut tables_imported = 0usize;
        let mut total_records = 0u64;
        let mut reencrypted_fields = 0usize;
        let mut last_progress_emit = std::time::Instant::now();

        for &table in TOPOLOGICAL_TABLE_ORDER {
            // Per Spec 002 §2/§3: legacy v1 sessions are invalidated on migration (users re-login).
            if manifest.source_kind == ArchiveSourceKind::BotseatV1 && table == "sessions" {
                continue;
            }
            // When importing into an existing target server, preserve the target's cloud computers.
            if preserve_target_computers && table == "computers" {
                continue;
            }
            let Some((file_path, expected_rows)) = verified_tables.get(table) else {
                continue;
            };
            if *expected_rows == 0 {
                continue;
            }

            let before_count: i64 =
                sqlx::query_scalar(&format!("SELECT COUNT(*)::bigint FROM public.{table}"))
                    .fetch_one(&mut **tx)
                    .await?;

            let columns: Vec<String> = sqlx::query_scalar(
                r#"
                SELECT column_name
                FROM information_schema.columns
                WHERE table_schema = 'public'
                  AND table_name = $1
                  AND is_generated = 'NEVER'
                ORDER BY ordinal_position ASC
                "#,
            )
            .bind(table)
            .fetch_all(&mut **tx)
            .await?;

            let mut table_inserted: u64 = 0;

            if !table_needs_row_mutation(table, manifest.source_kind) {
                // Fast zero-AST path: extract only top-level keys with `serde::de::IgnoredAny`,
                // splice raw JSONL lines directly into `[line1,line2,...]`, and bulk-insert via
                // `jsonb_populate_recordset(NULL::public.<table>, $1::text::jsonb)`.
                use std::io::BufRead as _;
                let f = std::fs::File::open(file_path)?;
                let mut reader = std::io::BufReader::with_capacity(128 * 1024, f);
                let mut line_buf = String::new();
                let mut line_no = 0usize;
                let mut batch_sig: Option<ColSignature> = None;
                let mut batch_json = String::with_capacity(IMPORT_BATCH_MAX_BYTES.min(512 * 1024));
                let mut batch_count: usize = 0;

                loop {
                    line_buf.clear();
                    let read_n = reader.read_line(&mut line_buf)?;
                    if read_n == 0 {
                        break;
                    }
                    line_no += 1;
                    let trimmed = line_buf.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let sig = extract_top_level_col_signature(&columns, trimmed).map_err(|e| {
                        DbError::archive(
                            "invalid_jsonl",
                            format!(
                                "Invalid JSON object in data/{table}.jsonl line {line_no}: {e}"
                            ),
                        )
                    })?;

                    let must_flush = batch_count > 0
                        && (batch_sig.as_ref() != Some(&sig)
                            || batch_count >= IMPORT_BATCH_MAX_ROWS
                            || batch_json.len().saturating_add(trimmed.len() + 2)
                                > IMPORT_BATCH_MAX_BYTES);

                    if must_flush {
                        batch_json.push(']');
                        flush_import_batch_json(
                            tx,
                            table,
                            &columns,
                            batch_sig.as_ref().expect("non-empty batch has signature"),
                            &batch_json,
                        )
                        .await?;
                        table_inserted += batch_count as u64;
                        batch_json.clear();
                        batch_count = 0;
                        let done_now = total_records + table_inserted;
                        if last_progress_emit.elapsed() >= std::time::Duration::from_millis(250) {
                            let frac = if planned_total_records > 0 {
                                (done_now as f64 / planned_total_records as f64).min(1.0)
                            } else {
                                1.0
                            };
                            on_progress(
                                15.0 + 75.0 * frac,
                                table,
                                format!(
                                    "Importing {table} ({done_now}/{planned_total_records} records)"
                                ),
                            );
                            last_progress_emit = std::time::Instant::now();
                        }
                    }

                    if batch_count == 0 {
                        batch_sig = Some(sig);
                        batch_json.push('[');
                    } else {
                        batch_json.push(',');
                    }
                    batch_json.push_str(trimmed);
                    batch_count += 1;
                }

                if batch_count > 0 {
                    batch_json.push(']');
                    flush_import_batch_json(
                        tx,
                        table,
                        &columns,
                        batch_sig.as_ref().expect("non-empty batch has signature"),
                        &batch_json,
                    )
                    .await?;
                    table_inserted += batch_count as u64;
                }
            } else {
                // Mutating / self-referencing tables (encrypted columns, system_settings secrets,
                // assets path normalization, device-link resets, group_tasks topological sort).
                let raw_text = tokio::fs::read_to_string(file_path).await?;
                let mut parsed_rows = Vec::with_capacity(*expected_rows as usize);
                for (line_no, line) in raw_text.lines().enumerate() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let val: Value = serde_json::from_str(trimmed).map_err(|e| {
                        DbError::archive(
                            "invalid_jsonl",
                            format!(
                                "Invalid JSON in data/{table}.jsonl line {}: {e}",
                                line_no + 1
                            ),
                        )
                    })?;
                    parsed_rows.push(val);
                }
                let ordered_rows = if table == "group_tasks" {
                    topological_sort_self_ref(&parsed_rows, "id", "parent_id")
                } else {
                    parsed_rows
                };

                let enc_cols = encrypted_columns_for_table(table);
                let is_self_ref = table == "group_tasks";
                let mut batch_sig: Option<ColSignature> = None;
                let mut batch_json = String::with_capacity(256 * 1024);
                let mut batch_count: usize = 0;
                let mut batch_self_ids: HashSet<String> = HashSet::new();

                for row_val in ordered_rows {
                    let Value::Object(mut row_obj) = row_val else {
                        return Err(DbError::archive(
                            "invalid_jsonl_row",
                            format!("Expected JSON object row in table '{table}'"),
                        ));
                    };

                    if table == "plugin_connections"
                        && row_obj.get("plugin_key").and_then(Value::as_str)
                            == Some("slack-stealth")
                    {
                        row_obj.insert("secrets_enc".to_owned(), Value::Null);
                    }

                    for &col in enc_cols {
                        reencrypted_fields += process_encrypted_column(
                            &mut row_obj,
                            col,
                            opts.source_auth_secret.as_deref(),
                            &opts.target_auth_secret,
                        )?;
                    }

                    if table == "system_settings"
                        && let Some(ns) = row_obj
                            .get("namespace")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                        && let Some(val) = row_obj.get_mut("value")
                    {
                        reencrypted_fields += legacy_crypto::process_system_setting_secrets(
                            &ns,
                            val,
                            opts.source_auth_secret.as_deref(),
                            &opts.target_auth_secret,
                        )?;
                    }

                    if table == "assets"
                        && let Some(sha) = row_obj
                            .get("sha256")
                            .and_then(Value::as_str)
                            .filter(|s| s.len() >= 2 && s.is_char_boundary(2))
                            .map(ToOwned::to_owned)
                    {
                        row_obj.insert(
                            "storage_path".to_owned(),
                            Value::String(format!("{}/{sha}", &sha[0..2])),
                        );
                    }

                    if manifest.source_kind == ArchiveSourceKind::BotseatV1
                        && matches!(table, "push_devices" | "host_machines")
                    {
                        row_obj.insert("auth_session_id".to_owned(), Value::Null);
                    }

                    if table == "host_machines" {
                        row_obj.insert(
                            "messages_send_without_asking".to_owned(),
                            Value::Bool(false),
                        );
                        row_obj.insert(
                            "messages_allowed_recipients".to_owned(),
                            Value::Array(Vec::new()),
                        );
                    }

                    if table == "plugin_connections" {
                        let plugin_key_str = row_obj
                            .get("plugin_key")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let conn_id_str = row_obj
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();

                        // Normalize legacy OutcomeGo plugin connection configs/credentials even when
                        // importing a previously-exported `BotseatV1` archive.
                        if manifest.source_kind == ArchiveSourceKind::BotseatV1
                            && plugin_key_str != "slack-stealth"
                        {
                            let mut cfg_val =
                                row_obj.get("config").cloned().unwrap_or_else(|| json!({}));
                            let mut sec_val = if let Some(enc_hex) =
                                row_obj.get("secrets_enc").and_then(Value::as_str)
                            {
                                let raw_bytes = decode_pg_bytea_hex(enc_hex)?;
                                let plain = decrypt_secret(&opts.target_auth_secret, &raw_bytes)?;
                                serde_json::from_slice::<Value>(&plain)
                                    .unwrap_or_else(|_| json!({}))
                            } else {
                                json!({})
                            };
                            let mut status_str = row_obj
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("disconnected")
                                .to_owned();
                            let mut last_err = row_obj
                                .get("last_error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let changed = legacy_v1::normalize_legacy_plugin_connection(
                                &plugin_key_str,
                                &conn_id_str,
                                &mut status_str,
                                &mut last_err,
                                &mut cfg_val,
                                &mut sec_val,
                                None,
                            );
                            if changed {
                                row_obj.insert("config".to_owned(), cfg_val);
                                row_obj.insert("status".to_owned(), Value::String(status_str));
                                if let Some(err) = last_err {
                                    row_obj.insert("last_error".to_owned(), Value::String(err));
                                }
                                if !sec_val.is_null() && sec_val != json!({}) {
                                    let bytes = serde_json::to_vec(&sec_val)?;
                                    let enc = encrypt_secret(&opts.target_auth_secret, &bytes)?;
                                    row_obj.insert(
                                        "secrets_enc".to_owned(),
                                        Value::String(encode_pg_bytea_hex(&enc)),
                                    );
                                } else {
                                    row_obj.insert("secrets_enc".to_owned(), Value::Null);
                                }
                            }
                        }

                        let is_slack = plugin_key_str == "slack-stealth";
                        let is_native_wechat_ready = plugin_key_str == "wechat"
                            && row_obj.get("status").and_then(Value::as_str) == Some("ready")
                            && row_obj
                                .get("config")
                                .and_then(|c| c.get("command"))
                                .and_then(Value::as_str)
                                .is_none_or(|c| c.trim().is_empty())
                            && row_obj
                                .get("secrets_enc")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty());
                        let is_persistent_device_link = matches!(
                            plugin_key_str.as_str(),
                            "whatsapp" | "signal" | "slack-stealth"
                        ) || (!is_native_wechat_ready
                            && row_obj
                                .get("config")
                                .and_then(|c| c.get("persistentState"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false));
                        if is_persistent_device_link {
                            row_obj.insert(
                                "status".to_owned(),
                                Value::String("needs_auth".to_owned()),
                            );
                            row_obj.insert("device_link_state".to_owned(), Value::Null);
                            row_obj.insert("poll_lease_owner".to_owned(), Value::Null);
                            row_obj.insert("poll_lease_expires_at".to_owned(), Value::Null);
                            if is_slack {
                                row_obj.insert("secrets_enc".to_owned(), Value::Null);
                            }
                            if let Some(cfg) =
                                row_obj.get_mut("config").and_then(Value::as_object_mut)
                            {
                                cfg.remove("event_cursor");
                                if is_slack {
                                    for k in [
                                        "sessionHealth",
                                        "sessionExpiredReason",
                                        "sessionExpiredAt",
                                        "teamId",
                                        "workspaceName",
                                        "userId",
                                        "userName",
                                        "workspaceDomain",
                                        "lastVerifiedAt",
                                        "authMethod",
                                    ] {
                                        cfg.remove(k);
                                    }
                                }
                            }
                        }
                    }

                    let sig = ColSignature::from_row(&columns, &row_obj);
                    let self_ref_depends_on_batch = is_self_ref
                        && row_obj
                            .get("parent_id")
                            .and_then(Value::as_str)
                            .is_some_and(|pid| batch_self_ids.contains(pid));
                    let self_id = if is_self_ref {
                        row_obj
                            .get("id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    } else {
                        None
                    };
                    let serialized = serde_json::to_string(&Value::Object(row_obj))?;

                    let must_flush = batch_count > 0
                        && (batch_sig.as_ref() != Some(&sig)
                            || batch_count >= IMPORT_BATCH_MAX_ROWS
                            || batch_json.len().saturating_add(serialized.len() + 2)
                                > IMPORT_BATCH_MAX_BYTES
                            || self_ref_depends_on_batch);

                    if must_flush {
                        batch_json.push(']');
                        flush_import_batch_json(
                            tx,
                            table,
                            &columns,
                            batch_sig.as_ref().expect("non-empty batch has signature"),
                            &batch_json,
                        )
                        .await?;
                        table_inserted += batch_count as u64;
                        batch_json.clear();
                        batch_count = 0;
                        batch_self_ids.clear();
                    }

                    if batch_count == 0 {
                        batch_sig = Some(sig);
                        batch_json.push('[');
                    } else {
                        batch_json.push(',');
                    }
                    batch_json.push_str(&serialized);
                    batch_count += 1;
                    if let Some(id) = self_id {
                        batch_self_ids.insert(id);
                    }
                }

                if batch_count > 0 {
                    batch_json.push(']');
                    flush_import_batch_json(
                        tx,
                        table,
                        &columns,
                        batch_sig.as_ref().expect("non-empty batch has signature"),
                        &batch_json,
                    )
                    .await?;
                    table_inserted += batch_count as u64;
                }
            }

            // Pre-commit transactional row-count verification for this table.
            let after_count: i64 =
                sqlx::query_scalar(&format!("SELECT COUNT(*)::bigint FROM public.{table}"))
                    .fetch_one(&mut **tx)
                    .await?;
            let expected_delta = *expected_rows as i64;
            if after_count - before_count != expected_delta {
                return Err(DbError::archive(
                    "record_count_mismatch",
                    format!(
                        "Post-insert row count mismatch on table '{table}': expected +{expected_delta}, got +{}",
                        after_count - before_count
                    ),
                ));
            }

            tables_imported += 1;
            total_records += table_inserted;
            if last_progress_emit.elapsed() >= std::time::Duration::from_millis(250)
                || total_records == planned_total_records
            {
                let frac = if planned_total_records > 0 {
                    (total_records as f64 / planned_total_records as f64).min(1.0)
                } else {
                    1.0
                };
                on_progress(
                    15.0 + 75.0 * frac,
                    table,
                    format!("Imported {table} ({total_records}/{planned_total_records} records)"),
                );
                last_progress_emit = std::time::Instant::now();
            }
        }

        // Step 4: Backfill post-0001 invariants (primary bot per owner) & reset BIGSERIAL sequences.
        on_progress(
            92.0,
            "finalize",
            "Finalizing sequences and persisting assets".to_owned(),
        );
        sqlx::query(
            r#"
            WITH earliest AS (
                SELECT DISTINCT ON (owner_user_id) id
                FROM public.bots
                WHERE archived_at IS NULL
                ORDER BY owner_user_id, created_at ASC, id ASC
            )
            UPDATE public.bots b
            SET is_primary = TRUE
            FROM earliest e
            WHERE b.id = e.id
              AND NOT EXISTS (
                  SELECT 1
                  FROM public.bots p
                  WHERE p.owner_user_id = b.owner_user_id
                    AND p.is_primary = TRUE
                    AND p.archived_at IS NULL
              )
            "#,
        )
        .execute(&mut **tx)
        .await?;

        reset_serial_sequence(tx, "channel_messages", "sequence").await?;
        reset_serial_sequence(tx, "channel_notifications", "sequence").await?;

        let max_event_sequence: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM public.events")
                .fetch_one(&mut **tx)
                .await?;

        // Step 5: Persist verified content-addressed assets to target asset_root using BotSeat's
        // canonical `<asset_root>/<sha[0..2]>/<sha256>` layout (`AssetStore::blob_path`).
        let asset_root = opts.asset_root.clone();
        let assets_count = verified_asset_files.len();
        tokio::task::spawn_blocking(move || -> Result<(), DbError> {
            std::fs::create_dir_all(&asset_root)?;
            for (sha, src_path) in &verified_asset_files {
                let dst_path = if sha.len() >= 2 {
                    let prefix_dir = asset_root.join(&sha[0..2]);
                    std::fs::create_dir_all(&prefix_dir)?;
                    prefix_dir.join(sha)
                } else {
                    asset_root.join(sha)
                };
                std::fs::copy(src_path, dst_path)?;
            }
            Ok(())
        })
        .await
        .map_err(|e| {
            DbError::archive("asset_copy_failed", format!("Asset copy panicked: {e}"))
        })??;

        on_progress(
            100.0,
            "done",
            format!(
                "Imported {} records across {} tables ({} assets)",
                total_records, tables_imported, assets_count
            ),
        );

        Ok(ImportSummary {
            tables_imported,
            total_records,
            assets_imported: assets_count,
            reencrypted_fields,
            max_event_sequence,
        })
    }
}

const IMPORT_BATCH_MAX_ROWS: usize = 1000;
const IMPORT_BATCH_MAX_BYTES: usize = 4 * 1024 * 1024;

fn table_needs_row_mutation(table: &str, source_kind: ArchiveSourceKind) -> bool {
    !encrypted_columns_for_table(table).is_empty()
        || matches!(
            table,
            "system_settings" | "assets" | "host_machines" | "plugin_connections" | "group_tasks"
        )
        || (source_kind == ArchiveSourceKind::BotseatV1 && table == "push_devices")
}

fn verify_jsonl_file_streaming(
    file_path: &Path,
    entry_path: &str,
    expected_sha: &str,
    expected_count: u64,
) -> Result<(), DbError> {
    use std::io::BufRead as _;

    let f = std::fs::File::open(file_path)?;
    let mut reader = std::io::BufReader::with_capacity(256 * 1024, f);
    let mut hasher = Sha256Context::new(&SHA256);
    let mut buf = Vec::with_capacity(32 * 1024);
    let mut line_count = 0u64;

    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf);
        let text = std::str::from_utf8(&buf).map_err(|e| {
            DbError::archive(
                "invalid_utf8",
                format!("Invalid UTF-8 in {entry_path}: {e}"),
            )
        })?;
        if !text.trim().is_empty() {
            line_count += 1;
        }
    }

    let actual_sha = hex::encode(hasher.finish().as_ref());
    if actual_sha != expected_sha {
        return Err(DbError::archive(
            "checksum_mismatch",
            format!(
                "JSONL checksum mismatch for '{entry_path}': expected {expected_sha}, got {actual_sha}"
            ),
        ));
    }
    if line_count != expected_count {
        return Err(DbError::archive(
            "record_count_mismatch",
            format!(
                "Record count mismatch for '{entry_path}': manifest says {expected_count}, file has {line_count}"
            ),
        ));
    }
    Ok(())
}

fn verify_asset_file_streaming(
    asset_file: &Path,
    expected_sha: &str,
    expected_size: u64,
) -> Result<(), DbError> {
    use std::io::Read as _;

    let mut f = std::fs::File::open(asset_file)?;
    let mut hasher = Sha256Context::new(&SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    if total != expected_size {
        return Err(DbError::archive(
            "asset_size_mismatch",
            format!(
                "Asset '{expected_sha}' byte size mismatch: expected {expected_size}, got {total}"
            ),
        ));
    }
    let actual_sha = hex::encode(hasher.finish().as_ref());
    if actual_sha != expected_sha {
        return Err(DbError::archive(
            "asset_checksum_mismatch",
            format!("Asset checksum mismatch for '{expected_sha}': got {actual_sha}"),
        ));
    }
    Ok(())
}

fn extract_top_level_col_signature(
    columns: &[String],
    json_line: &str,
) -> Result<ColSignature, serde_json::Error> {
    let keys: HashMap<std::borrow::Cow<'_, str>, serde::de::IgnoredAny> =
        serde_json::from_str(json_line)?;
    if columns.len() <= 128 {
        let mut mask = 0u128;
        for (idx, col) in columns.iter().enumerate() {
            if keys.contains_key(col.as_str()) {
                mask |= 1u128 << idx;
            }
        }
        Ok(ColSignature::Mask(mask))
    } else {
        let indices = columns
            .iter()
            .enumerate()
            .filter_map(|(idx, col)| keys.contains_key(col.as_str()).then_some(idx))
            .collect();
        Ok(ColSignature::Wide(indices))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ColSignature {
    Mask(u128),
    Wide(Vec<usize>),
}

impl ColSignature {
    fn from_row(columns: &[String], row: &Map<String, Value>) -> Self {
        if columns.len() <= 128 {
            let mut mask = 0u128;
            for (idx, col) in columns.iter().enumerate() {
                if row.contains_key(col.as_str()) {
                    mask |= 1u128 << idx;
                }
            }
            Self::Mask(mask)
        } else {
            let indices = columns
                .iter()
                .enumerate()
                .filter_map(|(idx, col)| row.contains_key(col.as_str()).then_some(idx))
                .collect();
            Self::Wide(indices)
        }
    }

    fn column_list(&self, columns: &[String]) -> String {
        let mut out = String::new();
        match self {
            Self::Mask(mask) => {
                for (idx, col) in columns.iter().enumerate() {
                    if (mask & (1u128 << idx)) != 0 {
                        if !out.is_empty() {
                            out.push_str(", ");
                        }
                        out.push('"');
                        out.push_str(col);
                        out.push('"');
                    }
                }
            }
            Self::Wide(indices) => {
                for &idx in indices {
                    if !out.is_empty() {
                        out.push_str(", ");
                    }
                    out.push('"');
                    out.push_str(&columns[idx]);
                    out.push('"');
                }
            }
        }
        out
    }
}

async fn flush_import_batch_json(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table: &str,
    columns: &[String],
    sig: &ColSignature,
    batch_json: &str,
) -> Result<(), DbError> {
    if batch_json.is_empty() {
        return Ok(());
    }
    let col_list = sig.column_list(columns);
    if col_list.is_empty() {
        return Err(DbError::archive(
            "invalid_jsonl_row",
            format!("Archive row for table '{table}' contained no recognized columns"),
        ));
    }
    let insert_sql = format!(
        "INSERT INTO public.{table} ({col_list}) SELECT {col_list} FROM jsonb_populate_recordset(NULL::public.{table}, $1::text::jsonb)"
    );
    sqlx::query(&insert_sql)
        .bind(batch_json)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Topologically sort self-referencing rows (e.g. multi-level `group_tasks`) so parents always
/// precede children across arbitrary nesting depths (3+ levels).
pub(crate) fn topological_sort_self_ref(
    rows: &[Value],
    id_field: &str,
    parent_field: &str,
) -> Vec<Value> {
    let mut id_to_idx: HashMap<String, usize> = HashMap::with_capacity(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        if let Some(id) = row.get(id_field).and_then(Value::as_str) {
            id_to_idx.insert(id.to_owned(), idx);
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut in_degree: Vec<usize> = vec![0; rows.len()];

    for (idx, row) in rows.iter().enumerate() {
        if let Some(pid) = row.get(parent_field).and_then(Value::as_str)
            && let Some(&parent_idx) = id_to_idx.get(pid)
            && parent_idx != idx
        {
            children[parent_idx].push(idx);
            in_degree[idx] += 1;
        }
    }

    let mut queue: VecDeque<usize> = in_degree
        .iter()
        .enumerate()
        .filter_map(|(i, &deg)| if deg == 0 { Some(i) } else { None })
        .collect();

    let mut ordered_indices = Vec::with_capacity(rows.len());
    let mut visited = HashSet::with_capacity(rows.len());
    while let Some(u) = queue.pop_front() {
        if visited.insert(u) {
            ordered_indices.push(u);
            for &v in &children[u] {
                in_degree[v] = in_degree[v].saturating_sub(1);
                if in_degree[v] == 0 {
                    queue.push_back(v);
                }
            }
        }
    }

    // Append any remaining cyclic/external-parent rows so DB FK constraints report any real error.
    for idx in 0..rows.len() {
        if visited.insert(idx) {
            ordered_indices.push(idx);
        }
    }

    ordered_indices
        .into_iter()
        .map(|i| rows[i].clone())
        .collect()
}

fn process_encrypted_column(
    row_obj: &mut Map<String, Value>,
    col: &str,
    source_secret: Option<&[u8]>,
    target_secret: &[u8],
) -> Result<usize, DbError> {
    let Some(val) = row_obj.get(col) else {
        return Ok(0);
    };
    if val.is_null() {
        return Ok(0);
    }
    let s = val.as_str().ok_or_else(|| {
        DbError::archive(
            "invalid_encrypted_column",
            format!("Encrypted column '{col}' must be a PG hex string"),
        )
    })?;
    let raw_bytes = decode_pg_bytea_hex(s)?;

    match source_secret {
        Some(src) => {
            let reenc = reencrypt_secret(src, target_secret, &raw_bytes)?;
            row_obj.insert(col.to_owned(), Value::String(encode_pg_bytea_hex(&reenc)));
            Ok(1)
        }
        None => {
            // Same-key import: verify the ciphertext decrypts cleanly under target_secret.
            let _ = decrypt_secret(target_secret, &raw_bytes)?;
            Ok(0)
        }
    }
}

pub(crate) fn encode_pg_bytea_hex(bytes: &[u8]) -> String {
    format!("\\x{}", hex::encode(bytes))
}

pub(crate) fn decode_pg_bytea_hex(s: &str) -> Result<Vec<u8>, DbError> {
    let hex_part = s.strip_prefix("\\x").unwrap_or(s);
    hex::decode(hex_part)
        .map_err(|e| DbError::archive("invalid_bytea_hex", format!("Invalid hex bytea: {e}")))
}

async fn reset_serial_sequence(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table: &str,
    column: &str,
) -> Result<(), DbError> {
    let max_val: i64 = sqlx::query_scalar(&format!(
        "SELECT COALESCE(MAX({column}), 0)::bigint FROM public.{table}"
    ))
    .fetch_one(&mut **tx)
    .await?;

    let (set_val, is_called) = if max_val > 0 {
        (max_val, true)
    } else {
        (1, false)
    };
    sqlx::query("SELECT setval(pg_get_serial_sequence($1, $2), $3, $4)")
        .bind(format!("public.{table}"))
        .bind(column)
        .bind(set_val)
        .bind(is_called)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn export_assets_from_entries(
    asset_entries: &[(String, String, i64)],
    asset_root: Option<&Path>,
    agent_data_root: Option<&Path>,
    extra_asset_files: Option<&HashMap<String, PathBuf>>,
    assets_out_dir: &Path,
) -> Result<Vec<AssetDigest>, DbError> {
    let required_blobs: Vec<&(String, String, i64)> = asset_entries
        .iter()
        .filter(|(_, _, size)| *size > 0)
        .collect();
    let has_extra = extra_asset_files.is_some_and(|m| !m.is_empty());
    if required_blobs.is_empty()
        && (asset_entries.is_empty() || (asset_root.is_none() && !has_extra))
    {
        return Ok(Vec::new());
    }
    if asset_root.is_none()
        && !required_blobs
            .iter()
            .all(|(sha, _, _)| extra_asset_files.is_some_and(|m| m.contains_key(sha)))
    {
        return Err(DbError::archive(
            "missing_asset_root",
            "Source database contains assets, so ExportOptions.asset_root must be provided",
        ));
    }

    let mut digests = Vec::new();
    let mut seen = HashSet::new();
    for (sha, storage_path, expected_size) in asset_entries {
        if !seen.insert(sha.clone()) {
            continue;
        }
        let mut candidates = Vec::with_capacity(7);
        // 0. Explicitly resolved files (e.g. legacy OutcomeGo bot avatars under agent-data/agents/)
        if let Some(extra_path) = extra_asset_files.and_then(|m| m.get(sha)) {
            candidates.push(extra_path.clone());
        }
        if let Some(root) = asset_root {
            // 1. OutcomeGo canonical `<asset_root>/<sha256>.blob`
            candidates.push(root.join(format!("{sha}.blob")));
            // 2. BotSeat v2 canonical `<asset_root>/<sha[0..2]>/<sha256>`
            if sha.len() >= 2 {
                candidates.push(root.join(&sha[0..2]).join(sha));
            }
            // 3. Explicit relative storage_path
            if !storage_path.is_empty() {
                candidates.push(root.join(storage_path));
            }
            // 4. Flat `<asset_root>/<sha256>`
            candidates.push(root.join(sha));
        }
        // 5. OutcomeGo agent-data attachment fallback
        if let Some(ad_root) = agent_data_root {
            candidates.push(ad_root.join("attachments").join(sha));
            candidates.push(ad_root.join("attachments").join(format!("{sha}.blob")));
        }

        let Some(src_path) = candidates.into_iter().find(|p| p.is_file()) else {
            if *expected_size <= 0 {
                // Zero-size metadata-only reference with no blob on disk: skip cleanly.
                continue;
            }
            return Err(DbError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("Source asset blob not found for sha256 '{sha}'"),
            )));
        };

        let bytes = tokio::fs::read(&src_path).await?;
        let actual_sha = sha256_hex(&bytes);
        if actual_sha != *sha {
            return Err(DbError::archive(
                "source_asset_corrupted",
                format!("Source asset '{sha}' failed SHA-256 check (got {actual_sha})"),
            ));
        }
        tokio::fs::write(assets_out_dir.join(sha), &bytes).await?;
        digests.push(AssetDigest {
            sha256: sha.clone(),
            byte_size: bytes.len() as u64,
        });
    }
    Ok(digests)
}

/// Compute a deterministic recursive SHA-256 digest of a workspace directory tree using hardware-
/// accelerated `ring` SHA-256 and buffered streaming reads on a blocking thread so large workspaces
/// stay fast even in unoptimized debug builds and never load entire files into RAM.
pub async fn hash_directory_tree(root: &Path) -> Result<String, DbError> {
    hash_directory_tree_with_progress(root, |_, _| {}).await
}

/// Same as [`hash_directory_tree`], invoking `on_progress(bytes_hashed, total_bytes)` periodically.
pub async fn hash_directory_tree_with_progress<F>(
    root: &Path,
    on_progress: F,
) -> Result<String, DbError>
where
    F: FnMut(u64, u64) + Send + 'static,
{
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || hash_directory_tree_blocking(&root, on_progress))
        .await
        .map_err(|e| DbError::archive("hash_task_failed", format!("Hash task panicked: {e}")))?
}

fn hash_directory_tree_blocking<F>(root: &Path, mut on_progress: F) -> Result<String, DbError>
where
    F: FnMut(u64, u64),
{
    use std::io::Read as _;

    let mut files = Vec::new();
    collect_files_sorted(root, root, &mut files)?;
    files.sort();

    let mut sized: Vec<(String, u64)> = Vec::with_capacity(files.len());
    let mut total_bytes = 0u64;
    for rel in files {
        let len = std::fs::metadata(root.join(&rel))?.len();
        total_bytes = total_bytes.saturating_add(len);
        sized.push((rel, len));
    }

    let mut hasher = Sha256Context::new(&SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    let mut done_bytes = 0u64;
    let mut last_emit = std::time::Instant::now();
    for (rel, len) in sized {
        let full = root.join(&rel);
        let mut f = std::fs::File::open(&full)?;
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(&len.to_be_bytes());
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            done_bytes = done_bytes.saturating_add(n as u64);
            if last_emit.elapsed() >= std::time::Duration::from_millis(250) {
                on_progress(done_bytes, total_bytes);
                last_emit = std::time::Instant::now();
            }
        }
    }
    on_progress(done_bytes, total_bytes);
    Ok(hex::encode(hasher.finish().as_ref()))
}

fn collect_files_sorted(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), DbError> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_sorted(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn topological_order_contains_exact_83_unique_tables() {
        assert_eq!(
            TOPOLOGICAL_TABLE_ORDER.len(),
            crate::EXPECTED_PHYSICAL_TABLE_COUNT as usize
        );
        let unique: HashSet<&str> = TOPOLOGICAL_TABLE_ORDER.iter().copied().collect();
        assert_eq!(unique.len(), crate::EXPECTED_PHYSICAL_TABLE_COUNT as usize);
    }

    #[test]
    fn topological_sort_orders_deeply_nested_group_tasks_parent_first() {
        let rows = vec![
            json!({ "id": "lvl3", "parent_id": "lvl2" }),
            json!({ "id": "lvl2", "parent_id": "lvl1" }),
            json!({ "id": "lvl4", "parent_id": "lvl3" }),
            json!({ "id": "lvl1", "parent_id": null }),
        ];
        let sorted = topological_sort_self_ref(&rows, "id", "parent_id");
        let ids: Vec<&str> = sorted.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["lvl1", "lvl2", "lvl3", "lvl4"]);
    }

    #[test]
    fn col_signature_distinguishes_omitted_default_columns() {
        let cols = vec![
            "id".to_owned(),
            "name".to_owned(),
            "role".to_owned(),
            "created_at".to_owned(),
        ];
        let r1 = json!({"id": "1", "name": "a", "created_at": "t"})
            .as_object()
            .unwrap()
            .clone();
        let r2 = json!({"id": "2", "name": "b", "role": "admin", "created_at": "t"})
            .as_object()
            .unwrap()
            .clone();
        let s1 = ColSignature::from_row(&cols, &r1);
        let s2 = ColSignature::from_row(&cols, &r2);
        assert_ne!(s1, s2);
        assert_eq!(s1.column_list(&cols), "\"id\", \"name\", \"created_at\"");
        assert_eq!(
            s2.column_list(&cols),
            "\"id\", \"name\", \"role\", \"created_at\""
        );
    }
}
