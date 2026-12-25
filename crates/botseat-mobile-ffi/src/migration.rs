//! One-shot, idempotent, crash-resumable migration for legacy Android (`EncryptedSharedPreferences`)
//! and legacy iOS (`DiskStore` JSON + `.attachments/` + Keychain) local stores (`design.md` §2.3.6).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::error::MobileError;
use crate::fingerprint::{compute_legacy_kotlin_partition_hash, compute_space_partition_key};
use crate::storage::StorageManager;
use crate::types::{
    DraftPayload, EnterpriseConnectionState, LocalAttachmentRef, MobileSpaceKind,
    MobileSpaceSession, OutboxMessageEntry, OutboxStatus, SpaceModelPolicy, WebProvidersPolicy,
};

pub const MIGRATION_MARKER_ANDROID_V1: &str = "migration-android-v1";
pub const MIGRATION_MARKER_IOS_V1: &str = "migration-ios-v1";
const SOURCE_ANDROID: &str = "android-v1";
const SOURCE_IOS: &str = "ios-v1";

/// Summary returned by both Android and iOS migration entry points.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    pub already_completed: bool,
    pub partitions_migrated: u32,
    pub partitions_skipped_checkpoint: u32,
    pub drafts_migrated: u32,
    pub drafts_skipped_existing: u32,
    pub outbox_migrated: u32,
    pub outbox_skipped_duplicate: u32,
    pub attachments_copied: u32,
    pub unmatched_partitions_staged: u32,
    pub machine_id_preserved: Option<String>,
    pub credentials_migrated: u32,
    pub consents_migrated: u32,
}

// ============================================================================
// Android Legacy Migration (`conversation-drafts`, `mobile-outbox`, `mobile-sessions`)
// ============================================================================

/// In-memory payload exported by Kotlin `LegacyStoreMigrationBridge` without writing temp files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyAndroidMigrationPayload {
    /// Raw entries from `mobile-sessions` (`accountKey -> Session JSON`, plus `__active_account_key__`).
    pub sessions_entries: HashMap<String, String>,
    /// Raw entries from `conversation-drafts` (`<partitionHash|legacyScope>|<conversationId> -> text`).
    pub drafts_entries: HashMap<String, String>,
    /// Raw entries from `mobile-outbox` (`outbox:<partitionHash|legacyScope> -> List<PendingSend> JSON`).
    pub outbox_entries: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAndroidSession {
    server: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    account_name: String,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    space_kind: Option<String>,
    #[serde(default)]
    enterprise_id: Option<String>,
    #[serde(default)]
    enterprise_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAndroidPendingSend {
    id: String,
    channel_id: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    attachments: Vec<LegacyAndroidAttachment>,
    #[serde(default)]
    failure: Option<String>,
    #[serde(default)]
    reply_to_message_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyAndroidAttachment {
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    asset_id: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    size: Option<i64>,
    #[serde(default)]
    byte_size: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedUnmatchedAndroid {
    drafts: BTreeMap<String, String>,
    outbox_raw: Option<String>,
}

/// Normalize server URL for legacy non-hashed key matching (strip trailing slashes).
fn strip_trailing_slashes(server: &str) -> String {
    server.trim().trim_end_matches('/').to_owned()
}

/// Build the 3 legacy non-hashed Android personal-only keys (`design.md` §2.3.6):
/// 1. `<server_no_slash_lower>|<account_name_lower>`
/// 2. `<server_no_slash>|<userId>`
/// 3. `<server_no_slash_lower>|<userId_lower>`
fn legacy_android_personal_scopes(session: &LegacyAndroidSession) -> Vec<String> {
    let server_raw = strip_trailing_slashes(&session.server);
    let server_lower = server_raw.to_ascii_lowercase();
    let mut scopes = Vec::new();
    let acct = session.account_name.trim().to_ascii_lowercase();
    if !server_lower.is_empty() && !acct.is_empty() {
        scopes.push(format!("{server_lower}|{acct}"));
    }
    if let Some(uid) = session
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "auth-disabled")
    {
        if !server_raw.is_empty() {
            scopes.push(format!("{server_raw}|{uid}"));
        }
        let uid_lower = uid.to_ascii_lowercase();
        if !server_lower.is_empty() {
            scopes.push(format!("{server_lower}|{uid_lower}"));
        }
    }
    scopes.sort();
    scopes.dedup();
    scopes
}

/// Execute idempotent, checkpoint-resumable Android legacy migration (`tasks.md` 1.4).
/// Never deletes source `EncryptedSharedPreferences`.
pub fn migrate_legacy_android(
    storage: &StorageManager,
    payload: &LegacyAndroidMigrationPayload,
) -> Result<MigrationReport, MobileError> {
    migrate_legacy_android_with_limit(storage, payload, None)
}

/// Internal variant supporting deterministic crash/interruption testing after `stop_after_partitions`.
pub(crate) fn migrate_legacy_android_with_limit(
    storage: &StorageManager,
    payload: &LegacyAndroidMigrationPayload,
    stop_after_partitions: Option<u32>,
) -> Result<MigrationReport, MobileError> {
    let meta = storage.open_meta()?;
    if meta.has_migration_marker(MIGRATION_MARKER_ANDROID_V1)? {
        return Ok(MigrationReport {
            already_completed: true,
            ..MigrationReport::default()
        });
    }

    let mut report = MigrationReport::default();

    // 1. Parse all saved sessions and build lookup tables:
    //    - hashed_lookup: (core_sha256 | kotlin_sha256 | raw_account_key) -> target_partition_key
    //    - personal_legacy_lookup: legacy non-hashed key -> personal_partition_key ONLY
    struct TargetPartition {
        partition_key: String,
        session: MobileSpaceSession,
        token: Option<String>,
    }

    let mut targets: BTreeMap<String, TargetPartition> = BTreeMap::new();
    let mut hashed_lookup: HashMap<String, String> = HashMap::new();
    let mut personal_legacy_lookup: HashMap<String, String> = HashMap::new();

    for (raw_key, raw_json) in &payload.sessions_entries {
        if raw_key == "__active_account_key__" {
            continue;
        }
        let Ok(legacy) = serde_json::from_str::<LegacyAndroidSession>(raw_json) else {
            continue;
        };
        let space_kind = legacy
            .space_kind
            .as_deref()
            .and_then(MobileSpaceKind::from_wire)
            .unwrap_or(MobileSpaceKind::Personal);
        let user_id_opt = legacy
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "auth-disabled");
        let ent_id_opt = legacy
            .enterprise_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let core_pk = match compute_space_partition_key(
            space_kind,
            &legacy.server,
            ent_id_opt,
            user_id_opt,
        ) {
            Ok(pk) => pk,
            Err(_) => continue,
        };
        let target_pk = core_pk.sha256.clone();

        hashed_lookup.insert(target_pk.clone(), target_pk.clone());
        hashed_lookup.insert(raw_key.clone(), target_pk.clone());
        if let Ok((_, kt_hash)) = compute_legacy_kotlin_partition_hash(
            space_kind,
            &legacy.server,
            ent_id_opt,
            user_id_opt,
        ) {
            hashed_lookup.insert(kt_hash, target_pk.clone());
        }

        // CRITICAL INVARIANT (`design.md` §2.3.6):
        // Non-hashed legacy scopes ONLY map to Personal space, NEVER Enterprise!
        if space_kind == MobileSpaceKind::Personal {
            for scope in legacy_android_personal_scopes(&legacy) {
                personal_legacy_lookup.insert(scope, target_pk.clone());
            }
        }

        let token = (!legacy.token.trim().is_empty()).then(|| legacy.token.clone());
        let model_policy = match space_kind {
            MobileSpaceKind::Personal => SpaceModelPolicy::personal(),
            MobileSpaceKind::Enterprise => {
                SpaceModelPolicy::enterprise(WebProvidersPolicy::ReadOnly)
            }
        };
        let session = MobileSpaceSession {
            space_partition_key: target_pk.clone(),
            server_url: legacy.server.trim().to_owned(),
            space_kind,
            user_id: user_id_opt.unwrap_or("__local__").to_owned(),
            username: (!legacy.account_name.trim().is_empty())
                .then(|| legacy.account_name.trim().to_owned()),
            display_name: None,
            enterprise_id: ent_id_opt.map(str::to_owned),
            enterprise_name: legacy.enterprise_name.clone(),
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy,
            has_token: token.is_some(),
        };
        targets.entry(target_pk.clone()).or_insert(TargetPartition {
            partition_key: target_pk,
            session,
            token,
        });
    }

    // 2. Bucket drafts and outbox entries by resolved target partition vs unmatched legacy scope
    let mut drafts_by_target: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut outbox_by_target: BTreeMap<String, Vec<LegacyAndroidPendingSend>> = BTreeMap::new();
    let mut unmatched: BTreeMap<String, StagedUnmatchedAndroid> = BTreeMap::new();

    for (raw_key, text) in &payload.drafts_entries {
        if text.is_empty() {
            continue;
        }
        let Some((scope, conv_id)) = raw_key.rsplit_once('|') else {
            continue;
        };
        if conv_id.is_empty() {
            continue;
        }
        let resolved = hashed_lookup
            .get(scope)
            .or_else(|| personal_legacy_lookup.get(scope))
            .or_else(|| {
                let lower = scope.to_ascii_lowercase();
                personal_legacy_lookup.get(&lower)
            });
        if let Some(target_pk) = resolved {
            drafts_by_target
                .entry(target_pk.clone())
                .or_default()
                .push((conv_id.to_owned(), text.clone()));
        } else {
            unmatched
                .entry(scope.to_owned())
                .or_insert_with(|| StagedUnmatchedAndroid {
                    drafts: BTreeMap::new(),
                    outbox_raw: None,
                })
                .drafts
                .insert(conv_id.to_owned(), text.clone());
        }
    }

    for (raw_key, raw_json) in &payload.outbox_entries {
        let Some(scope) = raw_key.strip_prefix("outbox:") else {
            continue;
        };
        let resolved = hashed_lookup
            .get(scope)
            .or_else(|| personal_legacy_lookup.get(scope))
            .or_else(|| {
                let lower = scope.to_ascii_lowercase();
                personal_legacy_lookup.get(&lower)
            });
        if let Some(target_pk) = resolved {
            if let Ok(items) = serde_json::from_str::<Vec<LegacyAndroidPendingSend>>(raw_json) {
                outbox_by_target
                    .entry(target_pk.clone())
                    .or_default()
                    .extend(items);
            }
        } else {
            unmatched
                .entry(scope.to_owned())
                .or_insert_with(|| StagedUnmatchedAndroid {
                    drafts: BTreeMap::new(),
                    outbox_raw: None,
                })
                .outbox_raw = Some(raw_json.clone());
        }
    }

    // 3. Migrate partition by partition with per-partition checkpoints for crash resumability
    let active_raw = payload.sessions_entries.get("__active_account_key__");
    let active_target = active_raw.and_then(|k| hashed_lookup.get(k)).cloned();
    let now = Utc::now().timestamp_millis();

    let mut processed_this_run = 0u32;
    for (pk, target) in &targets {
        if meta.has_migration_checkpoint(SOURCE_ANDROID, pk)? {
            report.partitions_skipped_checkpoint += 1;
            continue;
        }
        if let Some(limit) = stop_after_partitions
            && processed_this_run >= limit
        {
            return Ok(report);
        }

        let is_active = active_target.as_deref() == Some(pk.as_str());
        storage.save_session(&target.session, target.token.as_deref(), is_active)?;
        let part = storage.open_partition(&target.partition_key)?;

        if let Some(drafts) = drafts_by_target.get(pk) {
            for (conv_id, text) in drafts {
                // New draft takes precedence: do not overwrite existing non-empty draft
                if let Some(existing) = part.load_draft(conv_id)?
                    && (!existing.text.is_empty() || !existing.attachments.is_empty())
                {
                    report.drafts_skipped_existing += 1;
                    continue;
                }
                part.save_draft(
                    conv_id,
                    &DraftPayload {
                        text: text.clone(),
                        attachments: vec![],
                        reply_to_message_id: None,
                        is_fork: false,
                        updated_at_ms: now,
                        extra_json: None,
                    },
                )?;
                report.drafts_migrated += 1;
            }
        }

        if let Some(items) = outbox_by_target.get(pk) {
            for item in items {
                let entry = OutboxMessageEntry {
                    client_id: item.id.clone(),
                    space_id: pk.clone(),
                    channel_id: item.channel_id.clone(),
                    content: item.content.clone(),
                    attachment_refs: item
                        .attachments
                        .iter()
                        .map(|a| LocalAttachmentRef {
                            staged_id: None,
                            sha256: a.sha256.clone().or_else(|| a.asset_id.clone()),
                            file_name: a
                                .file_name
                                .clone()
                                .or_else(|| a.name.clone())
                                .unwrap_or_else(|| "attachment".to_owned()),
                            mime_type: a
                                .mime_type
                                .clone()
                                .unwrap_or_else(|| "application/octet-stream".to_owned()),
                            byte_size: a.byte_size.or(a.size).unwrap_or(0),
                        })
                        .collect(),
                    reply_to_message_id: item.reply_to_message_id.clone(),
                    status: OutboxStatus::Pending,
                    delivery_unconfirmed: false,
                    uploaded_file_ids_json: None,
                    draft_key: None,
                    failure_reason: item.failure.clone(),
                    server_message_id: None,
                    server_sequence: None,
                    created_at_ms: now,
                    updated_at_ms: now,
                };
                if part.insert_outbox_if_absent(&entry)? {
                    report.outbox_migrated += 1;
                } else {
                    report.outbox_skipped_duplicate += 1;
                }
            }
        }

        meta.mark_migration_checkpoint(SOURCE_ANDROID, pk)?;
        report.partitions_migrated += 1;
        processed_this_run += 1;
    }

    // 4. Stage unrecognizable legacy partitions for future claim when user signs back in
    for (legacy_scope, staged) in unmatched {
        let bytes = serde_json::to_vec(&staged).map_err(|e| {
            MobileError::storage("serialize_error", "暂存未识别旧分区失败。", e.to_string())
        })?;
        meta.store_unmatched_migration(SOURCE_ANDROID, &legacy_scope, &bytes)?;
        report.unmatched_partitions_staged += 1;
    }

    meta.mark_migration_completed(MIGRATION_MARKER_ANDROID_V1)?;
    Ok(report)
}

// ============================================================================
// iOS Legacy Migration (`DiskStore` JSON + `.attachments/` + Keychain)
// ============================================================================

/// Single iOS Keychain session record (`dev.botseat.mobile.swift.session`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyIosSessionEntry {
    pub account_key: String,
    pub server_url: String,
    pub token: Option<String>,
    pub user_id: Option<String>,
    pub username: Option<String>,
    pub space_kind: String,
    pub enterprise_id: Option<String>,
    pub enterprise_name: Option<String>,
    pub partition_hash: Option<String>,
}

/// One iOS `DiskStore` JSON file + its sibling `.attachments/` directory path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyIosDiskStoreEntry {
    /// Original partition hash or scope associated with this store.
    pub scope_hint: String,
    /// Raw contents of the `DiskStore` `.json` file (`SavedState`).
    pub saved_state_json: String,
    /// Optional absolute path to sibling `.attachments/` directory containing `<StagedFile.id>` files.
    pub attachments_dir: Option<String>,
}

/// Keychain items exported from `dev.botseat.mobile.swift.network-provider`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LegacyIosNetworkProviderKeychain {
    /// Existing `machine-id` (permanently preserved if present).
    pub machine_id: Option<String>,
    /// `credential:<server>|<machineId>` -> raw credential string.
    pub credentials: HashMap<String, String>,
    /// `consent:<server>|<deploymentId>` -> raw consent payload.
    pub consents: HashMap<String, String>,
}

/// Full in-memory payload exported by Swift `LegacyStoreMigrationBridge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyIosMigrationPayload {
    pub active_partition_hash: Option<String>,
    pub sessions: Vec<LegacyIosSessionEntry>,
    pub disk_stores: Vec<LegacyIosDiskStoreEntry>,
    pub network_provider: LegacyIosNetworkProviderKeychain,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyIosSavedState {
    #[serde(default)]
    drafts: BTreeMap<String, LegacyIosDraft>,
    #[serde(default)]
    outbox: Vec<LegacyIosPendingSend>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyIosDraft {
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<serde_json::Value>,
    #[serde(default)]
    staged_files: Option<Vec<LegacyIosStagedFile>>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    is_fork: bool,
    #[serde(default)]
    widget_selections: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    widget_custom_answers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyIosSendInput {
    client_id: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    attachments: Vec<serde_json::Value>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    reply_to_message_id: Option<String>,
}

fn parse_legacy_ios_asset_ref(att: &serde_json::Value) -> LocalAttachmentRef {
    let sha = att
        .get("sha256")
        .or_else(|| att.get("assetId"))
        .or_else(|| att.get("assetID"))
        .or_else(|| att.get("id"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let file_name = att
        .get("fileName")
        .or_else(|| att.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("attachment")
        .to_owned();
    let mime_type = att
        .get("mimeType")
        .and_then(|v| v.as_str())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let byte_size = att
        .get("byteSize")
        .or_else(|| att.get("size"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    LocalAttachmentRef {
        staged_id: None,
        sha256: sha,
        file_name,
        mime_type,
        byte_size,
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyIosPendingSend {
    channel_id: String,
    input: LegacyIosSendInput,
    #[serde(default)]
    failure: Option<String>,
    #[serde(default)]
    delivery_unconfirmed: Option<bool>,
    #[serde(default)]
    staged_files: Option<Vec<LegacyIosStagedFile>>,
    #[serde(default, alias = "uploadedFileIDs")]
    uploaded_file_ids: Option<BTreeMap<String, String>>,
    #[serde(default)]
    draft_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyIosStagedFile {
    id: String,
    file_name: String,
    mime_type: String,
    byte_size: i64,
}

/// Execute idempotent, attachment-first, checkpoint-resumable iOS legacy migration (`tasks.md` 1.4).
/// Copies staged attachments BEFORE committing drafts/outbox & checkpoints; preserves `machine-id`
/// even when network-provider credentials are absent; never deletes source files.
pub fn migrate_legacy_ios(
    storage: &StorageManager,
    payload: &LegacyIosMigrationPayload,
) -> Result<MigrationReport, MobileError> {
    let meta = storage.open_meta()?;
    if meta.has_migration_marker(MIGRATION_MARKER_IOS_V1)? {
        return Ok(MigrationReport {
            already_completed: true,
            ..MigrationReport::default()
        });
    }

    let mut report = MigrationReport::default();

    // 1. Preserve legacy `machine-id` permanently (even if no credential exists -> re-enroll reuses it)
    if let Some(mid) = payload
        .network_provider
        .machine_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        storage.set_persisted_machine_id(mid)?;
        report.machine_id_preserved = Some(mid.to_owned());
    }

    for (cred_key, cred_val) in &payload.network_provider.credentials {
        if !cred_val.trim().is_empty() {
            meta.put_meta_kv(&format!("netprov:{cred_key}"), cred_val.as_bytes())?;
            report.credentials_migrated += 1;
        }
    }
    for (consent_key, consent_val) in &payload.network_provider.consents {
        meta.put_meta_kv(&format!("netprov:{consent_key}"), consent_val.as_bytes())?;
        report.consents_migrated += 1;
    }

    // 2. Map legacy iOS sessions to canonical space partitions
    let mut scope_to_partition: HashMap<String, String> = HashMap::new();
    for s in &payload.sessions {
        let is_legacy_current = s.account_key == "current";
        let space_kind = if is_legacy_current {
            // Legacy single-slot "current" always belongs to personal space (`SecureSession.swift`)
            MobileSpaceKind::Personal
        } else {
            MobileSpaceKind::from_wire(&s.space_kind).unwrap_or(MobileSpaceKind::Personal)
        };
        let ent_id = if space_kind == MobileSpaceKind::Enterprise {
            s.enterprise_id.as_deref()
        } else {
            None
        };
        let pk = match compute_space_partition_key(
            space_kind,
            &s.server_url,
            ent_id,
            s.user_id.as_deref(),
        ) {
            Ok(pk) => pk.sha256,
            Err(_) => continue,
        };

        scope_to_partition.insert(pk.clone(), pk.clone());
        if let Some(h) = s.partition_hash.as_deref().filter(|h| !h.is_empty()) {
            scope_to_partition.insert(h.to_owned(), pk.clone());
        }
        if let Ok((_, kt_h)) = compute_legacy_kotlin_partition_hash(
            space_kind,
            &s.server_url,
            ent_id,
            s.user_id.as_deref(),
        ) {
            scope_to_partition.insert(kt_h, pk.clone());
        }

        let is_active = payload
            .active_partition_hash
            .as_deref()
            .map(|h| Some(h) == s.partition_hash.as_deref() || h == pk)
            .unwrap_or(false);
        let model_policy = match space_kind {
            MobileSpaceKind::Personal => SpaceModelPolicy::personal(),
            MobileSpaceKind::Enterprise => {
                SpaceModelPolicy::enterprise(WebProvidersPolicy::ReadOnly)
            }
        };
        let session = MobileSpaceSession {
            space_partition_key: pk.clone(),
            server_url: s.server_url.trim().to_owned(),
            space_kind,
            user_id: s
                .user_id
                .clone()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| "__local__".to_owned()),
            username: s.username.clone(),
            display_name: None,
            enterprise_id: ent_id.map(str::to_owned),
            enterprise_name: if space_kind == MobileSpaceKind::Enterprise {
                s.enterprise_name.clone()
            } else {
                None
            },
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy,
            has_token: s
                .token
                .as_deref()
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false),
        };
        storage.save_session(&session, s.token.as_deref(), is_active)?;
    }

    // 3. Migrate each DiskStore: copy staged attachments FIRST, then write drafts & outbox, then checkpoint
    let now = Utc::now().timestamp_millis();
    for store in &payload.disk_stores {
        let Some(target_pk) = scope_to_partition.get(&store.scope_hint).cloned() else {
            meta.store_unmatched_migration(
                SOURCE_IOS,
                &store.scope_hint,
                store.saved_state_json.as_bytes(),
            )?;
            report.unmatched_partitions_staged += 1;
            continue;
        };

        if meta.has_migration_checkpoint(SOURCE_IOS, &target_pk)? {
            report.partitions_skipped_checkpoint += 1;
            continue;
        }

        let saved: LegacyIosSavedState =
            serde_json::from_str(&store.saved_state_json).map_err(|e| {
                MobileError::validation(
                    "invalid_ios_saved_state",
                    "解析 iOS 旧版缓存 JSON 失败。",
                    format!("Failed parsing legacy iOS SavedState JSON: {e}"),
                )
            })?;
        let part = storage.open_partition(&target_pk)?;

        // Helper closure: copy a list of StagedFiles from `.attachments/<id>` into new cache BEFORE DB write
        let copy_staged = |files: &[LegacyIosStagedFile],
                           copied: &mut u32|
         -> Result<Vec<LocalAttachmentRef>, MobileError> {
            let mut refs = Vec::with_capacity(files.len());
            for f in files {
                let mut sha = part.find_cached_attachment_by_staged_id(&f.id)?;
                if sha.is_none()
                    && let Some(dir) = store.attachments_dir.as_deref()
                {
                    let src = Path::new(dir).join(&f.id);
                    if src.exists() {
                        let bytes = std::fs::read(&src).map_err(|e| {
                            MobileError::storage(
                                "ios_staged_attachment_read_failed",
                                "读取 iOS 旧版暂存附件失败。",
                                format!("Failed reading iOS staged file {}: {e}", f.id),
                            )
                        })?;
                        let cached_sha = part.cache_attachment_bytes(
                            &bytes,
                            Some(&f.id),
                            &f.file_name,
                            &f.mime_type,
                        )?;
                        *copied += 1;
                        sha = Some(cached_sha);
                    }
                }
                refs.push(LocalAttachmentRef {
                    staged_id: Some(f.id.clone()),
                    sha256: sha,
                    file_name: f.file_name.clone(),
                    mime_type: f.mime_type.clone(),
                    byte_size: f.byte_size,
                });
            }
            Ok(refs)
        };

        // Drafts
        for (channel_id, draft) in &saved.drafts {
            if let Some(existing) = part.load_draft(channel_id)?
                && (!existing.text.is_empty() || !existing.attachments.is_empty())
            {
                report.drafts_skipped_existing += 1;
                continue;
            }
            let staged_refs = copy_staged(
                draft.staged_files.as_deref().unwrap_or(&[]),
                &mut report.attachments_copied,
            )?;
            let mut all_refs = staged_refs;
            for att in &draft.attachments {
                all_refs.push(parse_legacy_ios_asset_ref(att));
            }
            let extra =
                if draft.widget_selections.is_some() || draft.widget_custom_answers.is_some() {
                    Some(
                        serde_json::json!({
                            "widgetSelections": draft.widget_selections,
                            "widgetCustomAnswers": draft.widget_custom_answers,
                        })
                        .to_string(),
                    )
                } else {
                    None
                };
            part.save_draft(
                channel_id,
                &DraftPayload {
                    text: draft.text.clone(),
                    attachments: all_refs,
                    reply_to_message_id: draft.reply_to.clone(),
                    is_fork: draft.is_fork,
                    updated_at_ms: now,
                    extra_json: extra,
                },
            )?;
            report.drafts_migrated += 1;
        }

        // Outbox items
        for item in &saved.outbox {
            let mut all_refs = copy_staged(
                item.staged_files.as_deref().unwrap_or(&[]),
                &mut report.attachments_copied,
            )?;
            for att in &item.input.attachments {
                all_refs.push(parse_legacy_ios_asset_ref(att));
            }
            let uploaded_json = item
                .uploaded_file_ids
                .as_ref()
                .map(|m| serde_json::to_string(m).unwrap_or_default());
            let content = if !item.input.content.is_empty() {
                item.input.content.clone()
            } else {
                item.input.text.clone().unwrap_or_default()
            };
            let entry = OutboxMessageEntry {
                client_id: item.input.client_id.clone(),
                space_id: target_pk.clone(),
                channel_id: item.channel_id.clone(),
                content,
                attachment_refs: all_refs,
                reply_to_message_id: item
                    .input
                    .reply_to_message_id
                    .clone()
                    .or_else(|| item.input.reply_to.clone()),
                status: OutboxStatus::Pending,
                delivery_unconfirmed: item.delivery_unconfirmed.unwrap_or(false),
                uploaded_file_ids_json: uploaded_json,
                draft_key: item.draft_key.clone(),
                failure_reason: item.failure.clone(),
                server_message_id: None,
                server_sequence: None,
                created_at_ms: now,
                updated_at_ms: now,
            };
            if part.insert_outbox_if_absent(&entry)? {
                report.outbox_migrated += 1;
            } else {
                report.outbox_skipped_duplicate += 1;
            }
        }

        meta.mark_migration_checkpoint(SOURCE_IOS, &target_pk)?;
        report.partitions_migrated += 1;
    }

    meta.mark_migration_completed(MIGRATION_MARKER_IOS_V1)?;
    Ok(report)
}

/// Reclaim staged `migration_unmatched` drafts/outbox when a user signs in to a matching space
/// (`design.md` §2.3.6). Personal-only legacy keys are ONLY matched for Personal sessions.
pub fn claim_unmatched_migrations(
    storage: &StorageManager,
    session: &MobileSpaceSession,
) -> Result<MigrationReport, MobileError> {
    let meta = storage.open_meta()?;
    let mut report = MigrationReport::default();
    let now = Utc::now().timestamp_millis();

    let mut match_keys = vec![session.space_partition_key.clone()];
    if let Ok((_, kt_hash)) = compute_legacy_kotlin_partition_hash(
        session.space_kind,
        &session.server_url,
        session.enterprise_id.as_deref(),
        Some(&session.user_id),
    ) {
        match_keys.push(kt_hash);
    }
    if session.space_kind == MobileSpaceKind::Personal {
        let synthetic = LegacyAndroidSession {
            server: session.server_url.clone(),
            token: String::new(),
            account_name: session.username.clone().unwrap_or_default(),
            user_id: Some(session.user_id.clone()),
            space_kind: Some("personal".to_owned()),
            enterprise_id: None,
            enterprise_name: None,
        };
        match_keys.extend(legacy_android_personal_scopes(&synthetic));
    }

    let part = storage.open_partition(&session.space_partition_key)?;

    // 1. Reclaim Android unmatched entries
    for (legacy_key, raw_bytes) in meta.list_unmatched_migrations(SOURCE_ANDROID)? {
        let matched = match_keys.iter().any(|k| {
            k == &legacy_key
                || (session.space_kind == MobileSpaceKind::Personal
                    && k.eq_ignore_ascii_case(&legacy_key))
        });
        if !matched {
            continue;
        }
        if let Ok(staged) = serde_json::from_slice::<StagedUnmatchedAndroid>(&raw_bytes) {
            for (conv_id, text) in staged.drafts {
                if let Some(existing) = part.load_draft(&conv_id)?
                    && (!existing.text.is_empty() || !existing.attachments.is_empty())
                {
                    report.drafts_skipped_existing += 1;
                    continue;
                }
                part.save_draft(
                    &conv_id,
                    &DraftPayload {
                        text,
                        attachments: vec![],
                        reply_to_message_id: None,
                        is_fork: false,
                        updated_at_ms: now,
                        extra_json: None,
                    },
                )?;
                report.drafts_migrated += 1;
            }
            if let Some(outbox_raw) = staged.outbox_raw
                && let Ok(items) =
                    serde_json::from_str::<Vec<LegacyAndroidPendingSend>>(&outbox_raw)
            {
                for item in items {
                    let entry = OutboxMessageEntry {
                        client_id: item.id,
                        space_id: session.space_partition_key.clone(),
                        channel_id: item.channel_id,
                        content: item.content,
                        attachment_refs: item
                            .attachments
                            .into_iter()
                            .map(|a| LocalAttachmentRef {
                                staged_id: None,
                                sha256: a.sha256.or(a.asset_id),
                                file_name: a
                                    .file_name
                                    .or(a.name)
                                    .unwrap_or_else(|| "attachment".to_owned()),
                                mime_type: a
                                    .mime_type
                                    .unwrap_or_else(|| "application/octet-stream".to_owned()),
                                byte_size: a.byte_size.or(a.size).unwrap_or(0),
                            })
                            .collect(),
                        reply_to_message_id: item.reply_to_message_id,
                        status: OutboxStatus::Pending,
                        delivery_unconfirmed: false,
                        uploaded_file_ids_json: None,
                        draft_key: None,
                        failure_reason: item.failure,
                        server_message_id: None,
                        server_sequence: None,
                        created_at_ms: now,
                        updated_at_ms: now,
                    };
                    if part.insert_outbox_if_absent(&entry)? {
                        report.outbox_migrated += 1;
                    } else {
                        report.outbox_skipped_duplicate += 1;
                    }
                }
            }
        }
        meta.remove_unmatched_migration(SOURCE_ANDROID, &legacy_key)?;
        report.partitions_migrated += 1;
    }

    // 2. Reclaim iOS unmatched entries
    for (legacy_key, raw_bytes) in meta.list_unmatched_migrations(SOURCE_IOS)? {
        if !match_keys.iter().any(|k| k == &legacy_key) {
            continue;
        }
        if let Ok(saved) = serde_json::from_slice::<LegacyIosSavedState>(&raw_bytes) {
            for (channel_id, draft) in saved.drafts {
                if let Some(existing) = part.load_draft(&channel_id)?
                    && (!existing.text.is_empty() || !existing.attachments.is_empty())
                {
                    report.drafts_skipped_existing += 1;
                    continue;
                }
                let refs: Vec<LocalAttachmentRef> = draft
                    .attachments
                    .iter()
                    .map(parse_legacy_ios_asset_ref)
                    .collect();
                part.save_draft(
                    &channel_id,
                    &DraftPayload {
                        text: draft.text,
                        attachments: refs,
                        reply_to_message_id: draft.reply_to,
                        is_fork: draft.is_fork,
                        updated_at_ms: now,
                        extra_json: None,
                    },
                )?;
                report.drafts_migrated += 1;
            }
            for item in saved.outbox {
                let refs: Vec<LocalAttachmentRef> = item
                    .input
                    .attachments
                    .iter()
                    .map(parse_legacy_ios_asset_ref)
                    .collect();
                let content = if !item.input.content.is_empty() {
                    item.input.content
                } else {
                    item.input.text.unwrap_or_default()
                };
                let entry = OutboxMessageEntry {
                    client_id: item.input.client_id,
                    space_id: session.space_partition_key.clone(),
                    channel_id: item.channel_id,
                    content,
                    attachment_refs: refs,
                    reply_to_message_id: item.input.reply_to_message_id.or(item.input.reply_to),
                    status: OutboxStatus::Pending,
                    delivery_unconfirmed: item.delivery_unconfirmed.unwrap_or(false),
                    uploaded_file_ids_json: item
                        .uploaded_file_ids
                        .map(|m| serde_json::to_string(&m).unwrap_or_default()),
                    draft_key: item.draft_key,
                    failure_reason: item.failure,
                    server_message_id: None,
                    server_sequence: None,
                    created_at_ms: now,
                    updated_at_ms: now,
                };
                if part.insert_outbox_if_absent(&entry)? {
                    report.outbox_migrated += 1;
                } else {
                    report.outbox_skipped_duplicate += 1;
                }
            }
        }
        meta.remove_unmatched_migration(SOURCE_IOS, &legacy_key)?;
        report.partitions_migrated += 1;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_storage() -> (tempfile::TempDir, StorageManager) {
        let dir = tempfile::tempdir().unwrap();
        let mgr = StorageManager::new(dir.path(), &[0x55u8; 32]).unwrap();
        (dir, mgr)
    }

    #[test]
    fn android_migration_full_resumable_dedup_and_personal_only_legacy_keys() {
        let (_dir, mgr) = test_storage();

        let personal_pk = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://shared.example.com",
            None,
            Some("u-1"),
        )
        .unwrap()
        .sha256;
        let ent_pk = compute_space_partition_key(
            MobileSpaceKind::Enterprise,
            "https://shared.example.com",
            Some("ent-1"),
            Some("u-1"),
        )
        .unwrap()
        .sha256;

        // Pre-seed a newer draft in personal partition on ch-keep to verify new-draft-wins
        let personal_db = mgr.open_partition(&personal_pk).unwrap();
        personal_db
            .save_draft(
                "ch-keep",
                &DraftPayload {
                    text: "brand-new-draft".to_owned(),
                    attachments: vec![],
                    reply_to_message_id: None,
                    is_fork: false,
                    updated_at_ms: 999,
                    extra_json: None,
                },
            )
            .unwrap();
        drop(personal_db);

        let mut sessions = HashMap::new();
        sessions.insert("__active_account_key__".to_owned(), personal_pk.clone());
        sessions.insert(
            personal_pk.clone(),
            serde_json::json!({
                "server": "https://shared.example.com/",
                "token": "tok-personal",
                "accountName": "Alice",
                "userId": "u-1",
                "spaceKind": "personal"
            })
            .to_string(),
        );
        sessions.insert(
            ent_pk.clone(),
            serde_json::json!({
                "server": "https://shared.example.com/",
                "token": "tok-ent",
                "accountName": "Alice",
                "userId": "u-1",
                "spaceKind": "enterprise",
                "enterpriseId": "ent-1",
                "enterpriseName": "Acme"
            })
            .to_string(),
        );

        let mut drafts = HashMap::new();
        // Legacy non-hashed key (same origin & user as BOTH personal and enterprise -> MUST go ONLY to personal!)
        drafts.insert(
            "https://shared.example.com|alice|ch-legacy".to_owned(),
            "legacy personal draft".to_owned(),
        );
        // Should NOT overwrite brand-new-draft
        drafts.insert(
            format!("{personal_pk}|ch-keep"),
            "old draft to ignore".to_owned(),
        );
        // Hashed enterprise draft -> goes to enterprise
        drafts.insert(format!("{ent_pk}|ch-ent"), "enterprise draft".to_owned());
        // Unrecognizable partition -> staged in migration_unmatched
        drafts.insert(
            "unknown-legacy-scope|ch-x".to_owned(),
            "orphaned draft".to_owned(),
        );

        let mut outbox = HashMap::new();
        outbox.insert(
            format!("outbox:{personal_pk}"),
            serde_json::json!([
                { "id": "cid-1", "channelId": "ch-1", "content": "hello", "attachments": [] },
                { "id": "cid-1", "channelId": "ch-1", "content": "hello dup", "attachments": [] }
            ])
            .to_string(),
        );
        outbox.insert(
            "outbox:https://shared.example.com|u-1".to_owned(),
            serde_json::json!([
                { "id": "cid-legacy", "channelId": "ch-2", "content": "from legacy key", "attachments": [] }
            ])
            .to_string(),
        );

        let payload = LegacyAndroidMigrationPayload {
            sessions_entries: sessions,
            drafts_entries: drafts,
            outbox_entries: outbox,
        };

        // Simulate crash after 1 partition
        let r1 = migrate_legacy_android_with_limit(&mgr, &payload, Some(1)).unwrap();
        assert!(!r1.already_completed);
        assert_eq!(r1.partitions_migrated, 1);

        // Resume and complete remaining partition
        let r2 = migrate_legacy_android(&mgr, &payload).unwrap();
        assert!(!r2.already_completed);
        assert_eq!(r2.partitions_skipped_checkpoint, 1);
        assert_eq!(r2.partitions_migrated, 1);
        assert_eq!(r2.unmatched_partitions_staged, 1);

        // Third run skips immediately because migration-android-v1 marker is committed
        let r3 = migrate_legacy_android(&mgr, &payload).unwrap();
        assert!(r3.already_completed);

        // Verify isolation: legacy non-hashed draft & outbox landed ONLY in personal, NEVER enterprise
        let p_db = mgr.open_partition(&personal_pk).unwrap();
        assert_eq!(
            p_db.load_draft("ch-legacy").unwrap().unwrap().text,
            "legacy personal draft"
        );
        assert_eq!(
            p_db.load_draft("ch-keep").unwrap().unwrap().text,
            "brand-new-draft"
        );
        let p_outbox = p_db.list_outbox_items(None).unwrap();
        assert_eq!(p_outbox.len(), 2); // cid-1 (deduped) + cid-legacy

        let e_db = mgr.open_partition(&ent_pk).unwrap();
        assert_eq!(
            e_db.load_draft("ch-ent").unwrap().unwrap().text,
            "enterprise draft"
        );
        assert!(e_db.load_draft("ch-legacy").unwrap().is_none());
        assert!(e_db.list_outbox_items(None).unwrap().is_empty());
    }

    #[test]
    fn ios_migration_copies_staged_attachments_preserves_unconfirmed_and_machine_id() {
        let (tmp, mgr) = test_storage();
        let staged_dir = tmp.path().join("legacy-ios-attachments");
        std::fs::create_dir_all(&staged_dir).unwrap();
        let att_id = "11111111-2222-3333-4444-555555555555";
        std::fs::write(staged_dir.join(att_id), b"fake-png-payload").unwrap();

        let personal_pk = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://home.botseat.dev",
            None,
            Some("u-ios"),
        )
        .unwrap()
        .sha256;

        let saved_state = serde_json::json!({
            "drafts": {
                "ch-draft": {
                    "text": "draft with image",
                    "attachments": [{
                        "assetId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "fileName": "uploaded.pdf",
                        "mimeType": "application/pdf",
                        "byteSize": 2048
                    }],
                    "stagedFiles": [{
                        "id": att_id,
                        "fileName": "photo.png",
                        "mimeType": "image/png",
                        "byteSize": 16
                    }],
                    "replyTo": "msg-parent",
                    "isFork": true,
                    "widgetSelections": { "q1": ["optA"] }
                }
            },
            "outbox": [{
                "channelId": "ch-send",
                "input": {
                    "clientId": "ios-cid-1",
                    "content": "pending photo",
                    "attachments": [{
                        "assetId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                        "fileName": "preuploaded.png",
                        "mimeType": "image/png",
                        "byteSize": 512
                    }]
                },
                "deliveryUnconfirmed": true,
                "stagedFiles": [{
                    "id": att_id,
                    "fileName": "photo.png",
                    "mimeType": "image/png",
                    "byteSize": 16
                }],
                "uploadedFileIDs": { "asset1:photo.png": att_id },
                "draftKey": "ch-send"
            }]
        })
        .to_string();

        // Notice: `credentials` is empty, simulating expired/missing credential -> machine-id still preserved!
        let payload = LegacyIosMigrationPayload {
            active_partition_hash: Some(personal_pk.clone()),
            sessions: vec![LegacyIosSessionEntry {
                account_key: format!("partition:{personal_pk}"),
                server_url: "https://home.botseat.dev".to_owned(),
                token: Some("ios-tok".to_owned()),
                user_id: Some("u-ios".to_owned()),
                username: Some("jackson".to_owned()),
                space_kind: "personal".to_owned(),
                enterprise_id: None,
                enterprise_name: None,
                partition_hash: Some(personal_pk.clone()),
            }],
            disk_stores: vec![LegacyIosDiskStoreEntry {
                scope_hint: personal_pk.clone(),
                saved_state_json: saved_state,
                attachments_dir: Some(staged_dir.to_string_lossy().into_owned()),
            }],
            network_provider: LegacyIosNetworkProviderKeychain {
                machine_id: Some("99add0ee-38b6-5d10-b3b8-ea90cff6b9ee".to_owned()),
                credentials: HashMap::new(),
                consents: HashMap::from([(
                    "consent:https://home.botseat.dev|dep-1".to_owned(),
                    "true".to_owned(),
                )]),
            },
        };

        let report = migrate_legacy_ios(&mgr, &payload).unwrap();
        assert!(!report.already_completed);
        assert_eq!(report.partitions_migrated, 1);
        assert_eq!(report.drafts_migrated, 1);
        assert_eq!(report.outbox_migrated, 1);
        // Same StagedFile.id referenced by both draft and outbox -> copied once (deduped!)
        assert_eq!(report.attachments_copied, 1);
        assert_eq!(
            report.machine_id_preserved.as_deref(),
            Some("99add0ee-38b6-5d10-b3b8-ea90cff6b9ee")
        );
        assert_eq!(report.consents_migrated, 1);
        assert_eq!(
            mgr.get_persisted_machine_id().unwrap().as_deref(),
            Some("99add0ee-38b6-5d10-b3b8-ea90cff6b9ee")
        );

        let part = mgr.open_partition(&personal_pk).unwrap();
        let draft = part.load_draft("ch-draft").unwrap().unwrap();
        assert_eq!(draft.text, "draft with image");
        assert!(draft.is_fork);
        assert_eq!(draft.reply_to_message_id.as_deref(), Some("msg-parent"));
        assert_eq!(draft.attachments.len(), 2);
        assert!(draft.attachments[0].sha256.is_some());
        assert_eq!(
            draft.attachments[1].sha256.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );

        let item = part.get_outbox_item("ios-cid-1").unwrap().unwrap();
        assert!(item.delivery_unconfirmed);
        assert_eq!(item.draft_key.as_deref(), Some("ch-send"));
        assert!(item.uploaded_file_ids_json.is_some());
        assert_eq!(item.attachment_refs.len(), 2);
        assert_eq!(
            item.attachment_refs[1].sha256.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );

        // Source file untouched
        assert!(staged_dir.join(att_id).exists());

        // Repeat call is idempotent skip
        let r2 = migrate_legacy_ios(&mgr, &payload).unwrap();
        assert!(r2.already_completed);
    }

    #[test]
    fn unmatched_legacy_partition_is_reclaimed_on_relogin() {
        let (_dir, mgr) = test_storage();
        let pk = compute_space_partition_key(
            MobileSpaceKind::Personal,
            "https://relogin.example.com",
            None,
            Some("u-relogin"),
        )
        .unwrap()
        .sha256;

        let mut drafts = HashMap::new();
        drafts.insert(format!("{pk}|ch-reclaim"), "saved before logout".to_owned());
        let payload = LegacyAndroidMigrationPayload {
            sessions_entries: HashMap::new(),
            drafts_entries: drafts,
            outbox_entries: HashMap::new(),
        };
        let r1 = migrate_legacy_android(&mgr, &payload).unwrap();
        assert_eq!(r1.unmatched_partitions_staged, 1);

        let session = MobileSpaceSession {
            space_partition_key: pk.clone(),
            server_url: "https://relogin.example.com".to_owned(),
            space_kind: MobileSpaceKind::Personal,
            user_id: "u-relogin".to_owned(),
            username: Some("relogin".to_owned()),
            display_name: None,
            enterprise_id: None,
            enterprise_name: None,
            connection_state: EnterpriseConnectionState::EnterpriseOnline,
            model_policy: SpaceModelPolicy::personal(),
            has_token: true,
        };
        let reclaimed = claim_unmatched_migrations(&mgr, &session).unwrap();
        assert_eq!(reclaimed.drafts_migrated, 1);
        let part = mgr.open_partition(&pk).unwrap();
        assert_eq!(
            part.load_draft("ch-reclaim").unwrap().unwrap().text,
            "saved before logout"
        );
    }
}
