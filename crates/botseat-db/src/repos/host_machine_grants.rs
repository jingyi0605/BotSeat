//! Repository for `host_machines` (table 75) and `host_machine_grants` (table 76) (`FP-056`).

use botseat_core::models::{HostMachine, HostMachineGrant};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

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
        .fetch_one(&self.pool)
        .await?;
        row_to_machine(&row)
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
