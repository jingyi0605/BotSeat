//! Repository for `host_machines` (table 75), `host_machine_grants` (table 76),
//! `approval_requests(kind = 'host_action')` (table 70), and `system_settings(namespace = 'browser_network')`
//! transactional deduplication (`Spec 007` `FP-056` + `Spec 013` `FP-091`/`FP-092`/`FP-098`).

use std::collections::{BTreeMap, HashSet};

use botseat_core::CoreError;
use botseat_core::enums::{ApprovalKind, ApprovalStatus, HostDeviceKind};
use botseat_core::host_bridge::{
    HostMachineCapabilities, MachineCleanupMode, MachineMessagesSettingsView,
    MessagesAllowedRecipientView, normalize_messages_recipient_key,
};
use botseat_core::models::{ApprovalRequest, HostMachine, HostMachineGrant};
use botseat_core::network_policy::BrowserNetworkSettings;
use botseat_core::new_uuid_v7;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

/// Prefix stored in `hardware_fingerprint_hash` for `--user-data-dir` isolated launches
/// (which intentionally have no shared hardware fingerprint).
pub const ISOLATED_FINGERPRINT_PREFIX: &str = "isolated:";

/// Result of a transactional host enrollment with same-fingerprint deduplication.
#[derive(Debug, Clone)]
pub struct EnrollDedupOutcome {
    pub machine: HostMachine,
    pub merged_machine_ids: Vec<Uuid>,
    pub merged_row_ids: Vec<Uuid>,
}

/// Result of `POST /api/v0/machines/cleanup`.
#[derive(Debug, Clone)]
pub struct CleanupMachinesOutcome {
    pub removed_machine_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
pub struct EnrollMachineInput {
    pub owner_user_id: String,
    pub machine_id: Uuid,
    pub device_kind: HostDeviceKind,
    /// Raw fingerprint hash or `isolated:<machine_id>` when isolated.
    pub hardware_fingerprint_hash: String,
    pub has_real_fingerprint: bool,
    pub display_name: String,
    pub transport: String,
    pub bridge_url: Option<String>,
    pub credential_hash: String,
    pub auth_session_id: Option<String>,
    pub capabilities: Value,
}

#[derive(Debug, Clone)]
pub struct HostMachineGrantsRepo {
    pool: PgPool,
}

impl HostMachineGrantsRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn upsert_host_machine(&self, m: &HostMachine) -> Result<HostMachine, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO host_machines (
                id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                display_name, transport, bridge_url, credential_hash, auth_session_id,
                enabled, capabilities, last_seen_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
            ON CONFLICT (machine_id) DO UPDATE SET
                display_name = EXCLUDED.display_name,
                transport = EXCLUDED.transport,
                bridge_url = EXCLUDED.bridge_url,
                enabled = EXCLUDED.enabled,
                capabilities = EXCLUDED.capabilities,
                last_seen_at = EXCLUDED.last_seen_at,
                updated_at = now()
            WHERE host_machines.owner_user_id = EXCLUDED.owner_user_id
            RETURNING id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                      display_name, transport, bridge_url, credential_hash, auth_session_id,
                      enabled, capabilities, last_seen_at, created_at, updated_at
            "#,
        )
        .bind(m.id)
        .bind(&m.owner_user_id)
        .bind(m.machine_id)
        .bind(m.device_kind.as_str())
        .bind(&m.hardware_fingerprint_hash)
        .bind(&m.display_name)
        .bind(&m.transport)
        .bind(&m.bridge_url)
        .bind(&m.credential_hash)
        .bind(&m.auth_session_id)
        .bind(m.enabled)
        .bind(&m.capabilities)
        .bind(m.last_seen_at)
        .bind(m.created_at)
        .bind(m.updated_at)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::conflict(
                "machine_id_conflict",
                "Host machine ID is already registered to another user",
            ))
        })?;
        row_to_machine(&row)
    }

    /// Transactional host machine enrollment with automatic same-hardware-fingerprint
    /// deduplication (`design.md` §2.3.1):
    /// 1. Rejects with `machine_disabled` if current machine is disabled or ALL duplicate
    ///    records with the same fingerprint are disabled.
    /// 2. Upserts the target `host_machines` row.
    /// 3. Migrates all `host_machine_grants.machine_id` rows from duplicate records to the
    ///    canonical row.
    /// 4. Rewrites & deduplicates `system_settings(namespace = 'browser_network')` references
    ///    (`source_order` / `by_computer` / legacy `machine_id`) from duplicate `machine_id`s
    ///    to the new `machine_id`.
    /// 5. Deletes the merged duplicate rows atomically in the same PG17 transaction.
    pub async fn enroll_with_fingerprint_dedup(
        &self,
        input: &EnrollMachineInput,
    ) -> Result<EnrollDedupOutcome, DbError> {
        let mut tx = self.pool.begin().await?;

        // Check existing row for this exact `machine_id`
        let existing_current: Option<HostMachine> = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            WHERE machine_id = $1
            FOR UPDATE
            "#,
        )
        .bind(input.machine_id)
        .fetch_optional(&mut *tx)
        .await?
        .as_ref()
        .map(row_to_machine)
        .transpose()?;

        if let Some(ref cur) = existing_current {
            if cur.owner_user_id != input.owner_user_id {
                return Err(DbError::Core(CoreError::conflict(
                    "machine_id_conflict",
                    "Host machine ID is already registered to another user",
                )));
            }
            if !cur.enabled {
                return Err(DbError::Core(CoreError::forbidden(
                    "machine_disabled",
                    "Host machine is disabled and must be re-enabled by owner before enrollment",
                )));
            }
        }

        // Find historical same-fingerprint relay records for this owner
        let duplicates: Vec<HostMachine> = if input.has_real_fingerprint
            && !input.hardware_fingerprint_hash.is_empty()
            && !input
                .hardware_fingerprint_hash
                .starts_with(ISOLATED_FINGERPRINT_PREFIX)
        {
            let rows = sqlx::query(
                r#"
                SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                       display_name, transport, bridge_url, credential_hash, auth_session_id,
                       enabled, capabilities, last_seen_at, created_at, updated_at
                FROM host_machines
                WHERE owner_user_id = $1
                  AND hardware_fingerprint_hash = $2
                  AND transport = 'relay'
                  AND machine_id <> $3
                FOR UPDATE
                "#,
            )
            .bind(&input.owner_user_id)
            .bind(&input.hardware_fingerprint_hash)
            .bind(input.machine_id)
            .fetch_all(&mut *tx)
            .await?;
            rows.iter()
                .map(row_to_machine)
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };

        // If current row does not yet exist and ALL historical duplicates are disabled -> 403 machine_disabled!
        if existing_current.is_none()
            && !duplicates.is_empty()
            && duplicates.iter().all(|d| !d.enabled)
        {
            return Err(DbError::Core(CoreError::forbidden(
                "machine_disabled",
                "Host machine is disabled and must be re-enabled by owner before enrollment",
            )));
        }

        let row_id = existing_current
            .as_ref()
            .map(|c| c.id)
            .unwrap_or_else(new_uuid_v7);

        let caps = if input.capabilities.is_null() {
            json!({})
        } else {
            input.capabilities.clone()
        };

        let upserted_row = sqlx::query(
            r#"
            INSERT INTO host_machines (
                id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                display_name, transport, bridge_url, credential_hash, auth_session_id,
                enabled, capabilities, last_seen_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, true, $11, now(), now(), now())
            ON CONFLICT (machine_id) DO UPDATE SET
                device_kind = EXCLUDED.device_kind,
                hardware_fingerprint_hash = EXCLUDED.hardware_fingerprint_hash,
                display_name = EXCLUDED.display_name,
                transport = EXCLUDED.transport,
                bridge_url = EXCLUDED.bridge_url,
                credential_hash = EXCLUDED.credential_hash,
                auth_session_id = EXCLUDED.auth_session_id,
                capabilities = CASE
                    WHEN EXCLUDED.capabilities = '{}'::jsonb THEN host_machines.capabilities
                    ELSE EXCLUDED.capabilities
                END,
                last_seen_at = now(),
                updated_at = now()
            WHERE host_machines.owner_user_id = EXCLUDED.owner_user_id
            RETURNING id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                      display_name, transport, bridge_url, credential_hash, auth_session_id,
                      enabled, capabilities, last_seen_at, created_at, updated_at
            "#,
        )
        .bind(row_id)
        .bind(&input.owner_user_id)
        .bind(input.machine_id)
        .bind(input.device_kind.as_str())
        .bind(&input.hardware_fingerprint_hash)
        .bind(&input.display_name)
        .bind(&input.transport)
        .bind(&input.bridge_url)
        .bind(&input.credential_hash)
        .bind(&input.auth_session_id)
        .bind(&caps)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::Core(CoreError::conflict(
                "machine_id_conflict",
                "Host machine ID is already registered to another user",
            ))
        })?;
        let machine = row_to_machine(&upserted_row)?;

        let mut merged_machine_ids = Vec::with_capacity(duplicates.len());
        let mut merged_row_ids = Vec::with_capacity(duplicates.len());

        if !duplicates.is_empty() {
            let dup_row_ids: Vec<Uuid> = duplicates.iter().map(|d| d.id).collect();
            let dup_mids: Vec<Uuid> = duplicates.iter().map(|d| d.machine_id).collect();

            // 1. Migrate all `host_machine_grants` to the surviving row's PK (`machine.id`)
            sqlx::query(
                r#"
                UPDATE host_machine_grants
                SET machine_id = $1, updated_at = now()
                WHERE machine_id = ANY($2)
                "#,
            )
            .bind(machine.id)
            .bind(&dup_row_ids)
            .execute(&mut *tx)
            .await?;

            // 2. Migrate `system_settings(namespace = 'browser_network')` JSONB references
            let bn_row: Option<(Value, i64)> = sqlx::query_as(
                "SELECT value, version FROM system_settings WHERE namespace = 'browser_network' FOR UPDATE",
            )
            .fetch_optional(&mut *tx)
            .await?;

            if let Some((bn_val, _ver)) = bn_row
                && let Ok(mut settings) = serde_json::from_value::<BrowserNetworkSettings>(bn_val)
            {
                let old_id_strs: HashSet<String> = dup_mids
                    .iter()
                    .map(Uuid::to_string)
                    .chain(dup_row_ids.iter().map(Uuid::to_string))
                    .collect();
                let new_mid_str = machine.machine_id.to_string();

                let mut changed =
                    rewrite_source_list(&mut settings.source_order, &old_id_strs, &new_mid_str);
                for list in settings.by_computer.values_mut() {
                    if rewrite_source_list(list, &old_id_strs, &new_mid_str) {
                        changed = true;
                    }
                }
                if changed {
                    settings.revision += 1;
                    let new_val = serde_json::to_value(&settings).unwrap_or_else(|_| json!({}));
                    sqlx::query(
                        r#"
                        UPDATE system_settings
                        SET value = $1, version = version + 1, updated_at = now()
                        WHERE namespace = 'browser_network'
                        "#,
                    )
                    .bind(&new_val)
                    .execute(&mut *tx)
                    .await?;
                }
            }

            // 3. Delete duplicate `host_machines` rows
            sqlx::query("DELETE FROM host_machines WHERE id = ANY($1)")
                .bind(&dup_row_ids)
                .execute(&mut *tx)
                .await?;

            merged_machine_ids = dup_mids;
            merged_row_ids = dup_row_ids;
        }

        tx.commit().await?;
        Ok(EnrollDedupOutcome {
            machine,
            merged_machine_ids,
            merged_row_ids,
        })
    }

    pub async fn get_host_machine(&self, id: Uuid) -> Result<Option<HostMachine>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_machine).transpose()
    }

    pub async fn get_host_machine_by_machine_id(
        &self,
        machine_id: Uuid,
    ) -> Result<Option<HostMachine>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            WHERE machine_id = $1
            "#,
        )
        .bind(machine_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_machine).transpose()
    }

    /// Resolve a host machine by either external `machine_id` OR internal PK `id`.
    pub async fn get_host_machine_by_any_id(
        &self,
        id_or_machine_id: Uuid,
    ) -> Result<Option<HostMachine>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            WHERE machine_id = $1 OR id = $1
            LIMIT 1
            "#,
        )
        .bind(id_or_machine_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_machine).transpose()
    }

    pub async fn list_host_machines(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<HostMachine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            WHERE owner_user_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_machine).collect()
    }

    pub async fn list_all_host_machines(&self) -> Result<Vec<HostMachine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_machine).collect()
    }

    pub async fn set_machine_enabled(
        &self,
        machine_id: Uuid,
        owner_user_id: &str,
        enabled: bool,
        rotated_credential_hash: Option<&str>,
    ) -> Result<Option<HostMachine>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = if enabled {
            sqlx::query(
                r#"
                UPDATE host_machines
                SET enabled = true, updated_at = now()
                WHERE (machine_id = $1 OR id = $1) AND owner_user_id = $2
                RETURNING id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                          display_name, transport, bridge_url, credential_hash, auth_session_id,
                          enabled, capabilities, last_seen_at, created_at, updated_at
                "#,
            )
            .bind(machine_id)
            .bind(owner_user_id)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            let new_cred = rotated_credential_hash.unwrap_or("revoked");
            sqlx::query(
                r#"
                UPDATE host_machines
                SET enabled = false,
                    credential_hash = $3,
                    auth_session_id = NULL,
                    updated_at = now()
                WHERE (machine_id = $1 OR id = $1) AND owner_user_id = $2
                RETURNING id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                          display_name, transport, bridge_url, credential_hash, auth_session_id,
                          enabled, capabilities, last_seen_at, created_at, updated_at
                "#,
            )
            .bind(machine_id)
            .bind(owner_user_id)
            .bind(new_cred)
            .fetch_optional(&mut *tx)
            .await?
        };

        let machine = row.as_ref().map(row_to_machine).transpose()?;
        if let Some(ref m) = machine
            && !enabled
        {
            // Disabling a host machine revokes all its grants in the same transaction
            sqlx::query(
                r#"
                UPDATE host_machine_grants
                SET revoked_at = COALESCE(revoked_at, now()), updated_at = now()
                WHERE machine_id = $1 AND revoked_at IS NULL
                "#,
            )
            .bind(m.id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(machine)
    }

    pub async fn delete_host_machine(
        &self,
        machine_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Option<HostMachine>, DbError> {
        let row = sqlx::query(
            r#"
            DELETE FROM host_machines
            WHERE (machine_id = $1 OR id = $1) AND owner_user_id = $2
            RETURNING id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                      display_name, transport, bridge_url, credential_hash, auth_session_id,
                      enabled, capabilities, last_seen_at, created_at, updated_at
            "#,
        )
        .bind(machine_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_machine).transpose()
    }

    pub async fn update_machine_heartbeat(
        &self,
        machine_id: Uuid,
        display_name: Option<&str>,
        capabilities: Option<&Value>,
    ) -> Result<Option<HostMachine>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE host_machines
            SET display_name = COALESCE($2, display_name),
                capabilities = COALESCE($3, capabilities),
                last_seen_at = now(),
                updated_at = now()
            WHERE machine_id = $1
            RETURNING id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                      display_name, transport, bridge_url, credential_hash, auth_session_id,
                      enabled, capabilities, last_seen_at, created_at, updated_at
            "#,
        )
        .bind(machine_id)
        .bind(display_name)
        .bind(capabilities)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_machine).transpose()
    }

    /// One-click cleanup (`mode = offline | duplicates`, `design.md` §2.3.1):
    /// - NEVER deletes any machine in `online_machine_ids` or equal to `exclude_machine_id`.
    /// - In `duplicates` mode:
    ///   1) Groups by identical real `hardware_fingerprint_hash` and keeps highest-priority 1.
    ///   2) For remaining rows, groups by `device_kind + ":" + lower(trim(display_name))`,
    ///      strictly deleting ONLY legacy/isolated rows WITHOUT a real hardware fingerprint
    ///      (NEVER deletes another physical machine with its own distinct hardware fingerprint!).
    pub async fn cleanup_machines(
        &self,
        owner_user_id: &str,
        mode: MachineCleanupMode,
        online_machine_ids: &HashSet<Uuid>,
        exclude_machine_id: Option<Uuid>,
    ) -> Result<CleanupMachinesOutcome, DbError> {
        let machines = self.list_host_machines(owner_user_id).await?;
        let is_protected = |m: &HostMachine| -> bool {
            online_machine_ids.contains(&m.machine_id)
                || exclude_machine_id == Some(m.machine_id)
                || exclude_machine_id == Some(m.id)
        };

        let mut to_remove_pks: Vec<Uuid> = Vec::new();
        let mut to_remove_mids: Vec<Uuid> = Vec::new();
        let mut marked: HashSet<Uuid> = HashSet::new();

        match mode {
            MachineCleanupMode::Offline => {
                for m in &machines {
                    if !is_protected(m) {
                        marked.insert(m.id);
                        to_remove_pks.push(m.id);
                        to_remove_mids.push(m.machine_id);
                    }
                }
            }
            MachineCleanupMode::Duplicates => {
                let rank_key = |m: &HostMachine| {
                    let is_excluded = exclude_machine_id == Some(m.machine_id)
                        || exclude_machine_id == Some(m.id);
                    let is_online = online_machine_ids.contains(&m.machine_id);
                    let has_fp = has_real_hardware_fingerprint(&m.hardware_fingerprint_hash);
                    (
                        is_excluded,
                        is_online,
                        m.enabled,
                        has_fp,
                        m.last_seen_at,
                        m.created_at,
                    )
                };

                // Pass 1: group by real hardware_fingerprint_hash
                let mut by_fp: BTreeMap<String, Vec<&HostMachine>> = BTreeMap::new();
                for m in &machines {
                    if has_real_hardware_fingerprint(&m.hardware_fingerprint_hash) {
                        by_fp
                            .entry(m.hardware_fingerprint_hash.clone())
                            .or_default()
                            .push(m);
                    }
                }
                for mut group in by_fp.into_values() {
                    if group.len() <= 1 {
                        continue;
                    }
                    group.sort_by_key(|m| std::cmp::Reverse(rank_key(m)));
                    for dup in group.into_iter().skip(1) {
                        if !is_protected(dup) && marked.insert(dup.id) {
                            to_remove_pks.push(dup.id);
                            to_remove_mids.push(dup.machine_id);
                        }
                    }
                }

                // Pass 2: group remaining rows by `device_kind:lower(trim(display_name))`,
                // strictly deleting ONLY legacy rows that have NO real hardware fingerprint.
                let mut by_label: BTreeMap<String, Vec<&HostMachine>> = BTreeMap::new();
                for m in &machines {
                    if marked.contains(&m.id) {
                        continue;
                    }
                    let key = format!(
                        "{}:{}",
                        m.device_kind.as_str(),
                        m.display_name.trim().to_ascii_lowercase()
                    );
                    by_label.entry(key).or_default().push(m);
                }
                for mut group in by_label.into_values() {
                    if group.len() <= 1 {
                        continue;
                    }
                    group.sort_by_key(|m| std::cmp::Reverse(rank_key(m)));
                    for dup in group.into_iter().skip(1) {
                        if !is_protected(dup)
                            && !has_real_hardware_fingerprint(&dup.hardware_fingerprint_hash)
                            && marked.insert(dup.id)
                        {
                            to_remove_pks.push(dup.id);
                            to_remove_mids.push(dup.machine_id);
                        }
                    }
                }
            }
        }

        if !to_remove_pks.is_empty() {
            sqlx::query("DELETE FROM host_machines WHERE id = ANY($1)")
                .bind(&to_remove_pks)
                .execute(&self.pool)
                .await?;
        }

        Ok(CleanupMachinesOutcome {
            removed_machine_ids: to_remove_mids,
        })
    }

    pub async fn list_machines_by_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<HostMachine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
                   display_name, transport, bridge_url, credential_hash, auth_session_id,
                   enabled, capabilities, last_seen_at, created_at, updated_at
            FROM host_machines
            WHERE auth_session_id = $1
            "#,
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_machine).collect()
    }

    pub async fn insert_grant(&self, g: &HostMachineGrant) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO host_machine_grants (
                id, machine_id, owner_user_id, scope_type, scope_id,
                allowed_capabilities, allow_browser_egress, allow_host_shell,
                allow_file_transfer, expires_at, revoked_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
        )
        .bind(g.id)
        .bind(g.machine_id)
        .bind(&g.owner_user_id)
        .bind(&g.scope_type)
        .bind(&g.scope_id)
        .bind(&g.allowed_capabilities)
        .bind(g.allow_browser_egress)
        .bind(g.allow_host_shell)
        .bind(g.allow_file_transfer)
        .bind(g.expires_at)
        .bind(g.revoked_at)
        .bind(g.created_at)
        .bind(g.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_grant(&self, grant_id: Uuid) -> Result<Option<HostMachineGrant>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, machine_id, owner_user_id, scope_type, scope_id,
                   allowed_capabilities, allow_browser_egress, allow_host_shell,
                   allow_file_transfer, expires_at, revoked_at, created_at, updated_at
            FROM host_machine_grants
            WHERE id = $1
            "#,
        )
        .bind(grant_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_grant).transpose()
    }

    pub async fn list_grants_for_owner(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<HostMachineGrant>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, machine_id, owner_user_id, scope_type, scope_id,
                   allowed_capabilities, allow_browser_egress, allow_host_shell,
                   allow_file_transfer, expires_at, revoked_at, created_at, updated_at
            FROM host_machine_grants
            WHERE owner_user_id = $1
            ORDER BY created_at DESC
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_grant).collect()
    }

    pub async fn list_grants_filtered(
        &self,
        owner_user_id: &str,
        machine_pk: Option<Uuid>,
        include_revoked: bool,
    ) -> Result<Vec<HostMachineGrant>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, machine_id, owner_user_id, scope_type, scope_id,
                   allowed_capabilities, allow_browser_egress, allow_host_shell,
                   allow_file_transfer, expires_at, revoked_at, created_at, updated_at
            FROM host_machine_grants
            WHERE owner_user_id = $1
              AND ($2::uuid IS NULL OR machine_id = $2)
              AND ($3::bool OR revoked_at IS NULL)
            ORDER BY created_at DESC
            "#,
        )
        .bind(owner_user_id)
        .bind(machine_pk)
        .bind(include_revoked)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_grant).collect()
    }

    pub async fn list_active_grants_for_machine(
        &self,
        machine_pk: Uuid,
    ) -> Result<Vec<HostMachineGrant>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, machine_id, owner_user_id, scope_type, scope_id,
                   allowed_capabilities, allow_browser_egress, allow_host_shell,
                   allow_file_transfer, expires_at, revoked_at, created_at, updated_at
            FROM host_machine_grants
            WHERE machine_id = $1
              AND revoked_at IS NULL
              AND (expires_at IS NULL OR expires_at > now())
            ORDER BY created_at DESC
            "#,
        )
        .bind(machine_pk)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_grant).collect()
    }

    pub async fn revoke_grant(&self, grant_id: Uuid, owner_user_id: &str) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE host_machine_grants
            SET revoked_at = COALESCE(revoked_at, now()),
                updated_at = now()
            WHERE id = $1 AND owner_user_id = $2
            "#,
        )
        .bind(grant_id)
        .bind(owner_user_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn revoke_grant_returning(
        &self,
        grant_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Option<(HostMachineGrant, Uuid)>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE host_machine_grants g
            SET revoked_at = COALESCE(g.revoked_at, now()),
                updated_at = now()
            FROM host_machines m
            WHERE g.id = $1
              AND g.owner_user_id = $2
              AND m.id = g.machine_id
            RETURNING g.id, g.machine_id, g.owner_user_id, g.scope_type, g.scope_id,
                      g.allowed_capabilities, g.allow_browser_egress, g.allow_host_shell,
                      g.allow_file_transfer, g.expires_at, g.revoked_at, g.created_at, g.updated_at,
                      m.machine_id AS external_machine_id
            "#,
        )
        .bind(grant_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(r) => {
                let grant = row_to_grant(&r)?;
                let ext_mid: Uuid = r.try_get("external_machine_id")?;
                Ok(Some((grant, ext_mid)))
            }
            None => Ok(None),
        }
    }

    pub async fn revoke_all_for_machine(&self, machine_pk: Uuid) -> Result<u64, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE host_machine_grants
            SET revoked_at = COALESCE(revoked_at, now()), updated_at = now()
            WHERE machine_id = $1 AND revoked_at IS NULL
            "#,
        )
        .bind(machine_pk)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Revoke every grant and disable every host machine belonging to `owner_user_id`
    /// (e.g. employee freeze/offboarding). Returns all affected external `machine_id`s.
    pub async fn revoke_all_for_owner(&self, owner_user_id: &str) -> Result<Vec<Uuid>, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r#"
            UPDATE host_machine_grants
            SET revoked_at = COALESCE(revoked_at, now()), updated_at = now()
            WHERE owner_user_id = $1 AND revoked_at IS NULL
            "#,
        )
        .bind(owner_user_id)
        .execute(&mut *tx)
        .await?;

        let affected: Vec<Uuid> = sqlx::query_scalar(
            r#"
            UPDATE host_machines
            SET enabled = false,
                credential_hash = 'revoked:' || id::text,
                auth_session_id = NULL,
                updated_at = now()
            WHERE owner_user_id = $1
            RETURNING machine_id
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(affected)
    }

    /// Revoke all active `host_machine_grants` across the space (when enterprise host machine
    /// policy is switched off) and return every affected external `machine_id`.
    pub async fn revoke_all_grants_globally(&self) -> Result<Vec<Uuid>, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r#"
            UPDATE host_machine_grants
            SET revoked_at = COALESCE(revoked_at, now()), updated_at = now()
            WHERE revoked_at IS NULL
            "#,
        )
        .execute(&mut *tx)
        .await?;

        let all_mids: Vec<Uuid> = sqlx::query_scalar("SELECT machine_id FROM host_machines")
            .fetch_all(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(all_mids)
    }

    // --- `approval_requests(kind = 'host_action')` (table 70) ---

    pub async fn insert_host_action_approval(
        &self,
        owner_user_id: &str,
        bot_id: Option<Uuid>,
        run_id: Option<Uuid>,
        source_call_id: Option<&str>,
        request_payload: &Value,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<ApprovalRequest, DbError> {
        let now = Utc::now();
        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO approval_requests (
                id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                source_call_id, status, policy_version, read_lease_digest,
                request_payload, decision_payload, expires_at, decided_at, consumed_at,
                created_at, updated_at
            )
            VALUES ($1, 'host_action', $2, $3, $4, NULL, NULL, $5, 'pending', NULL, NULL, $6, NULL, $7, NULL, NULL, $8, $8)
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                      source_call_id, status, policy_version, read_lease_digest,
                      request_payload, decision_payload, expires_at, decided_at, consumed_at,
                      created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(owner_user_id)
        .bind(bot_id)
        .bind(run_id)
        .bind(source_call_id)
        .bind(request_payload)
        .bind(expires_at)
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        row_to_approval(&row)
    }

    pub async fn decide_host_action_approval(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
        approved: bool,
        comment: Option<&str>,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let new_status = if approved { "approved" } else { "denied" };
        let decision = json!({
            "decision": if approved { "approve" } else { "deny" },
            "comment": comment.unwrap_or(""),
        });
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = $3,
                decision_payload = $4,
                decided_at = now(),
                updated_at = now()
            WHERE id = $1
              AND owner_user_id = $2
              AND kind = 'host_action'
              AND status = 'pending'
              AND (expires_at IS NULL OR expires_at > now())
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                      source_call_id, status, policy_version, read_lease_digest,
                      request_payload, decision_payload, expires_at, decided_at, consumed_at,
                      created_at, updated_at
            "#,
        )
        .bind(approval_id)
        .bind(owner_user_id)
        .bind(new_status)
        .bind(&decision)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    pub async fn get_approval_by_id(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                   source_call_id, status, policy_version, read_lease_digest,
                   request_payload, decision_payload, expires_at, decided_at, consumed_at,
                   created_at, updated_at
            FROM approval_requests
            WHERE id = $1
              AND owner_user_id = $2
            "#,
        )
        .bind(approval_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    pub async fn get_host_action_approval(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                   source_call_id, status, policy_version, read_lease_digest,
                   request_payload, decision_payload, expires_at, decided_at, consumed_at,
                   created_at, updated_at
            FROM approval_requests
            WHERE id = $1
              AND owner_user_id = $2
              AND kind = 'host_action'
            "#,
        )
        .bind(approval_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    pub async fn list_host_action_approvals(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<ApprovalRequest>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                   source_call_id, status, policy_version, read_lease_digest,
                   request_payload, decision_payload, expires_at, decided_at, consumed_at,
                   created_at, updated_at
            FROM approval_requests
            WHERE owner_user_id = $1
              AND kind = 'host_action'
            ORDER BY created_at DESC
            LIMIT 50
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_approval).collect()
    }

    pub async fn mark_host_action_approval_consumed(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = $1
              AND owner_user_id = $2
              AND kind = 'host_action'
              AND status = 'approved'
              AND (expires_at IS NULL OR expires_at > now())
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                      source_call_id, status, policy_version, read_lease_digest,
                      request_payload, decision_payload, expires_at, decided_at, consumed_at,
                      created_at, updated_at
            "#,
        )
        .bind(approval_id)
        .bind(owner_user_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval).transpose()
    }

    /// Returns `true` if ANY grant row (active or revoked/expired) exists for this host machine,
    /// allowing personal-space callers to honor explicit grant revocation rather than silently
    /// falling back to unrestricted access after a grant is revoked.
    pub async fn has_any_grant_for_machine(&self, machine_pk: Uuid) -> Result<bool, DbError> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM host_machine_grants WHERE machine_id = $1)",
        )
        .bind(machine_pk)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Read a host machine's Messages auto-send setting and allowed recipients list (`FP-093`).
    pub async fn get_messages_settings(
        &self,
        machine_id: Uuid,
    ) -> Result<Option<MachineMessagesSettingsView>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT capabilities, messages_send_without_asking, messages_allowed_recipients
            FROM host_machines
            WHERE machine_id = $1
            "#,
        )
        .bind(machine_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let caps_json: Value = row.try_get("capabilities")?;
        let caps: HostMachineCapabilities = serde_json::from_value(caps_json).unwrap_or_default();
        let msg_cap = caps.messages().unwrap_or_default();
        let send_without_asking: bool = row.try_get("messages_send_without_asking")?;
        let raw_list: Value = row.try_get("messages_allowed_recipients")?;
        let allowed_recipients: Vec<MessagesAllowedRecipientView> =
            serde_json::from_value(raw_list).unwrap_or_default();

        Ok(Some(MachineMessagesSettingsView {
            machine_id,
            messages_supported: msg_cap.supported,
            messages_enabled: msg_cap.enabled,
            send_without_asking,
            allowed_recipients,
        }))
    }

    /// Update `messages_send_without_asking` and/or remove an allowed recipient for `machine_id`.
    pub async fn update_messages_settings(
        &self,
        machine_id: Uuid,
        send_without_asking: Option<bool>,
        remove_recipient: Option<&str>,
    ) -> Result<Option<MachineMessagesSettingsView>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"
            SELECT messages_send_without_asking, messages_allowed_recipients
            FROM host_machines
            WHERE machine_id = $1
            FOR UPDATE
            "#,
        )
        .bind(machine_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };

        let mut flag: bool = row.try_get("messages_send_without_asking")?;
        if let Some(next_flag) = send_without_asking {
            flag = next_flag;
        }
        let raw_list: Value = row.try_get("messages_allowed_recipients")?;
        let mut list: Vec<MessagesAllowedRecipientView> =
            serde_json::from_value(raw_list).unwrap_or_default();
        if let Some(raw_rec) = remove_recipient {
            let norm = normalize_messages_recipient_key(raw_rec);
            list.retain(|entry| entry.recipient != raw_rec && entry.recipient != norm);
        }
        let next_json = serde_json::to_value(&list).unwrap_or_else(|_| serde_json::json!([]));

        sqlx::query(
            r#"
            UPDATE host_machines
            SET messages_send_without_asking = $2,
                messages_allowed_recipients = $3,
                updated_at = now()
            WHERE machine_id = $1
            "#,
        )
        .bind(machine_id)
        .bind(flag)
        .bind(&next_json)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.get_messages_settings(machine_id).await
    }

    /// Return `true` when sending via `machine_id` (optionally to `recipient`) skips the approval card.
    pub async fn is_messages_send_allowed(
        &self,
        machine_id: Uuid,
        recipient: Option<&str>,
    ) -> Result<bool, DbError> {
        let row = sqlx::query(
            r#"
            SELECT capabilities, messages_send_without_asking, messages_allowed_recipients
            FROM host_machines
            WHERE machine_id = $1 AND enabled = true
            "#,
        )
        .bind(machine_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let caps_json: Value = row.try_get("capabilities")?;
        let caps: HostMachineCapabilities = serde_json::from_value(caps_json).unwrap_or_default();
        let msg_cap = caps.messages().unwrap_or_default();
        if !msg_cap.supported || !msg_cap.enabled {
            return Ok(false);
        }
        let send_without_asking: bool = row.try_get("messages_send_without_asking")?;
        if send_without_asking {
            return Ok(true);
        }
        let Some(rec) = recipient else {
            return Ok(false);
        };
        let key = normalize_messages_recipient_key(rec);
        let raw_list: Value = row.try_get("messages_allowed_recipients")?;
        let list: Vec<MessagesAllowedRecipientView> =
            serde_json::from_value(raw_list).unwrap_or_default();
        Ok(list.iter().any(|entry| entry.recipient == key))
    }

    /// Upsert an allowed recipient handle for `machine_id`.
    pub async fn allow_messages_recipient(
        &self,
        machine_id: Uuid,
        recipient: &str,
        recipient_name: Option<&str>,
    ) -> Result<(), DbError> {
        let key = normalize_messages_recipient_key(recipient);
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT messages_allowed_recipients FROM host_machines WHERE machine_id = $1 FOR UPDATE",
        )
        .bind(machine_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(());
        };
        let raw_list: Value = row.try_get("messages_allowed_recipients")?;
        let mut list: Vec<MessagesAllowedRecipientView> =
            serde_json::from_value(raw_list).unwrap_or_default();
        if let Some(existing) = list.iter_mut().find(|e| e.recipient == key) {
            if let Some(name) = recipient_name {
                existing.recipient_name = Some(name.to_owned());
            }
        } else {
            list.push(MessagesAllowedRecipientView {
                recipient: key,
                recipient_name: recipient_name.map(str::to_owned),
            });
        }
        let next_json = serde_json::to_value(&list).unwrap_or_else(|_| serde_json::json!([]));
        sqlx::query(
            "UPDATE host_machines SET messages_allowed_recipients = $2, updated_at = now() WHERE machine_id = $1",
        )
        .bind(machine_id)
        .bind(&next_json)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Clear all auto-send rules (`messages_send_without_asking = false` and all allowed recipients)
    /// when a host flips its Messages toggle (`requirements.md` 需求 4.7).
    pub async fn clear_messages_send_rules(&self, machine_id: Uuid) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE host_machines
            SET messages_send_without_asking = false,
                messages_allowed_recipients = '[]'::jsonb,
                updated_at = now()
            WHERE machine_id = $1
            "#,
        )
        .bind(machine_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

pub fn has_real_hardware_fingerprint(fp: &str) -> bool {
    let t = fp.trim();
    !t.is_empty() && !t.starts_with(ISOLATED_FINGERPRINT_PREFIX)
}

fn rewrite_source_list(list: &mut Vec<String>, old_ids: &HashSet<String>, new_id: &str) -> bool {
    let mut changed = false;
    let mut seen = HashSet::new();
    let mut next = Vec::with_capacity(list.len());
    for entry in list.iter() {
        let mapped = if old_ids.contains(entry) {
            changed = true;
            new_id.to_owned()
        } else {
            entry.clone()
        };
        if seen.insert(mapped.clone()) {
            next.push(mapped);
        } else {
            changed = true;
        }
    }
    if changed {
        *list = next;
    }
    changed
}

fn row_to_machine(r: &sqlx::postgres::PgRow) -> Result<HostMachine, DbError> {
    Ok(HostMachine {
        id: r.try_get("id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        machine_id: r.try_get("machine_id")?,
        device_kind: r.try_get::<String, _>("device_kind")?.parse()?,
        hardware_fingerprint_hash: r.try_get("hardware_fingerprint_hash")?,
        display_name: r.try_get("display_name")?,
        transport: r.try_get("transport")?,
        bridge_url: r.try_get("bridge_url")?,
        credential_hash: r.try_get("credential_hash")?,
        auth_session_id: r.try_get("auth_session_id")?,
        enabled: r.try_get("enabled")?,
        capabilities: r.try_get("capabilities")?,
        last_seen_at: r.try_get("last_seen_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_grant(r: &sqlx::postgres::PgRow) -> Result<HostMachineGrant, DbError> {
    Ok(HostMachineGrant {
        id: r.try_get("id")?,
        machine_id: r.try_get("machine_id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        scope_type: r.try_get("scope_type")?,
        scope_id: r.try_get("scope_id")?,
        allowed_capabilities: r.try_get("allowed_capabilities")?,
        allow_browser_egress: r.try_get("allow_browser_egress")?,
        allow_host_shell: r.try_get("allow_host_shell")?,
        allow_file_transfer: r.try_get("allow_file_transfer")?,
        expires_at: r.try_get("expires_at")?,
        revoked_at: r.try_get("revoked_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_approval(r: &sqlx::postgres::PgRow) -> Result<ApprovalRequest, DbError> {
    let kind_str: String = r.try_get("kind")?;
    let kind: ApprovalKind = kind_str.parse().map_err(|_| {
        DbError::Core(CoreError::validation(
            "corrupt_approval_kind",
            format!("Unknown approval kind '{kind_str}'"),
        ))
    })?;
    let status_str: String = r.try_get("status")?;
    let status = match status_str.as_str() {
        "verification_pending" => ApprovalStatus::VerificationPending,
        "approval_pending" => ApprovalStatus::ApprovalPending,
        "pending" => ApprovalStatus::Pending,
        "approved" => ApprovalStatus::Approved,
        "denied" => ApprovalStatus::Denied,
        "expired" => ApprovalStatus::Expired,
        "consumed" => ApprovalStatus::Consumed,
        other => {
            return Err(DbError::Core(CoreError::validation(
                "corrupt_approval_status",
                format!("Unknown approval status '{other}'"),
            )));
        }
    };
    Ok(ApprovalRequest {
        id: r.try_get("id")?,
        kind,
        owner_user_id: r.try_get("owner_user_id")?,
        bot_id: r.try_get("bot_id")?,
        run_id: r.try_get("run_id")?,
        channel_id: r.try_get("channel_id")?,
        message_id: r.try_get("message_id")?,
        source_call_id: r.try_get("source_call_id")?,
        status,
        policy_version: r.try_get("policy_version")?,
        read_lease_digest: r.try_get("read_lease_digest")?,
        request_payload: r.try_get("request_payload")?,
        decision_payload: r.try_get("decision_payload")?,
        expires_at: r.try_get("expires_at")?,
        decided_at: r.try_get("decided_at")?,
        consumed_at: r.try_get("consumed_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
