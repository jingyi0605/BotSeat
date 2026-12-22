//! `HostMachineGrantService`: enterprise host-machine policy gate, fine-grained scope &
//! capability/flag (`allow_browser_egress` / `allow_host_shell` / `allow_file_transfer`)
//! authorization, high-isolation/dedicated computer anti-proliferation guard, sanitized audit
//! events, and `approval_requests(kind = 'host_action')` helpers (`FP-091`, `FP-092`, `FP-098`).

use botseat_core::enums::{ComputerRole, SettingsNamespace};
use botseat_core::models::{Computer, HostMachine, HostMachineGrant, NewEvent};
use botseat_db::{EventLogRepo, HostMachineGrantsRepo, IdentityRepo};
use chrono::Utc;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone)]
pub struct GrantAuthRequest<'a> {
    pub owner_user_id: &'a str,
    pub scope_type: Option<&'a str>,
    pub scope_id: Option<&'a str>,
    pub capability: Option<&'a str>,
    pub require_browser_egress: bool,
    pub require_host_shell: bool,
    pub require_file_transfer: bool,
    /// When `true` (e.g., enterprise space or explicitly controlled grant mode), a matching
    /// non-revoked, non-expired `host_machine_grants` row is strictly mandatory.
    pub enforce_grant: bool,
}

pub struct HostMachineGrantService;

impl HostMachineGrantService {
    /// Check whether enterprise host-machine policy is currently enabled.
    /// Personal space always returns `true`.
    /// Enterprise space checks `system_settings(namespace = 'features').enterpriseHostMachinesAllowed`
    /// with fallback to env `BOTSEAT_ENTERPRISE_ALLOW_HOST_MACHINE` (default `true` unless disabled).
    pub async fn is_enterprise_host_machine_allowed(
        pool: &PgPool,
        is_enterprise: bool,
    ) -> ApiResult<bool> {
        if !is_enterprise {
            return Ok(true);
        }
        let repo = IdentityRepo::new(pool.clone());
        if let Some(setting) = repo.get_setting(SettingsNamespace::Features).await?
            && let Some(flag) = setting
                .value
                .get("enterpriseHostMachinesAllowed")
                .and_then(|v| v.as_bool())
        {
            return Ok(flag);
        }
        let env_allowed = std::env::var("BOTSEAT_ENTERPRISE_ALLOW_HOST_MACHINE")
            .ok()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(true);
        Ok(env_allowed)
    }

    /// Authoritative gate checking machine enabled status, owner match, enterprise policy,
    /// and matching active `host_machine_grants` record (including boolean capability flags).
    pub async fn assert_authorized(
        pool: &PgPool,
        is_enterprise: bool,
        machine: &HostMachine,
        req: &GrantAuthRequest<'_>,
    ) -> ApiResult<Option<HostMachineGrant>> {
        if !machine.enabled {
            return Err(ApiError::forbidden(
                "machine_disabled",
                "Host machine is disabled",
            ));
        }

        if is_enterprise && !Self::is_enterprise_host_machine_allowed(pool, true).await? {
            return Err(ApiError::forbidden(
                "env_host_machine_unauthorized",
                "Enterprise host-machine policy is disabled",
            ));
        }

        if machine.owner_user_id != req.owner_user_id {
            return Err(ApiError::forbidden(
                "env_host_machine_unauthorized",
                "Host machine does not belong to the requesting user",
            ));
        }

        let grants_repo = HostMachineGrantsRepo::new(pool.clone());
        let active_grants = grants_repo
            .list_active_grants_for_machine(machine.id)
            .await?;

        // Check whether grant enforcement applies: always mandatory in enterprise space OR when
        // caller requests strict controlled enforcement (or when any grant exists for this machine
        // and specific scope/flag was requested).
        let must_check_grant = is_enterprise || req.enforce_grant;

        if !must_check_grant {
            // Personal space zero-regression path: if the owner created explicit grants for this
            // machine and scope, verify the flag; otherwise allow personal owner directly.
            if active_grants.is_empty() {
                return Ok(None);
            }
            if let Some(matched) = find_matching_grant(&active_grants, req) {
                return Ok(Some(matched));
            }
            // If owner explicitly created grants on this machine for the EXACT requested
            // `(scope_type, scope_id)` with restrictive flags, honor that restriction;
            // unscoped personal calls remain zero-regression allowed.
            if let (Some(st), Some(sid)) = (req.scope_type, req.scope_id) {
                let same_scope_exists = active_grants
                    .iter()
                    .any(|g| g.scope_type == st && g.scope_id == sid);
                if same_scope_exists {
                    return Err(denied_error_for_request(req));
                }
            }
            return Ok(None);
        }

        match find_matching_grant(&active_grants, req) {
            Some(matched) => Ok(Some(matched)),
            None => Err(denied_error_for_request(req)),
        }
    }

    /// Enterprise anti-proliferation guard for browser network egress (`design.md` §2.3.2 & §2.3.3):
    /// - High-isolation (`isolation_rank > 0`) or dedicated (`role == Dedicated`) enterprise
    ///   computers are UNCONDITIONALLY forbidden from using employee host egress!
    /// - Standard enterprise computers require an active, unrevoked, non-expired
    ///   `host_machine_grants` row with `allow_browser_egress = true`.
    pub async fn can_use_as_browser_egress(
        pool: &PgPool,
        is_enterprise: bool,
        machine: &HostMachine,
        computer: Option<&Computer>,
    ) -> ApiResult<bool> {
        if !machine.enabled {
            return Ok(false);
        }
        if !is_enterprise {
            return Ok(true);
        }
        if !Self::is_enterprise_host_machine_allowed(pool, true).await? {
            return Ok(false);
        }
        if let Some(comp) = computer
            && (comp.isolation_rank > 0 || comp.role == ComputerRole::Dedicated)
        {
            return Ok(false);
        }

        let grants_repo = HostMachineGrantsRepo::new(pool.clone());
        let grants = grants_repo
            .list_active_grants_for_machine(machine.id)
            .await?;
        let now = Utc::now();
        let allowed = grants.iter().any(|g| {
            g.revoked_at.is_none()
                && g.expires_at.is_none_or(|exp| exp > now)
                && g.allow_browser_egress
                && g.owner_user_id == machine.owner_user_id
        });
        Ok(allowed)
    }

    /// Record a sanitized audit event into `event_log` (NEVER includes credentials, fingerprints,
    /// screenshots, or cookie values).
    pub async fn record_audit_event(
        pool: &PgPool,
        topic: &str,
        entity_id: Option<String>,
        payload: serde_json::Value,
    ) {
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(_) => return,
        };
        let _ = EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: topic.to_owned(),
                entity_id,
                payload,
            },
        )
        .await;
        let _ = tx.commit().await;
    }

    /// Helper to produce a clean sanitized payload for grant audit events.
    pub fn sanitized_grant_audit_payload(
        grant: &HostMachineGrant,
        external_machine_id: Uuid,
    ) -> serde_json::Value {
        json!({
            "grantId": grant.id,
            "machineId": external_machine_id,
            "ownerUserId": grant.owner_user_id,
            "scopeType": grant.scope_type,
            "scopeId": grant.scope_id,
            "allowedCapabilities": grant.allowed_capabilities,
            "allowBrowserEgress": grant.allow_browser_egress,
            "allowHostShell": grant.allow_host_shell,
            "allowFileTransfer": grant.allow_file_transfer,
            "revokedAt": grant.revoked_at,
        })
    }
}

fn find_matching_grant(
    active_grants: &[HostMachineGrant],
    req: &GrantAuthRequest<'_>,
) -> Option<HostMachineGrant> {
    let now = Utc::now();
    active_grants
        .iter()
        .find(|g| {
            if g.revoked_at.is_some() || g.expires_at.is_some_and(|e| e <= now) {
                return false;
            }
            if g.owner_user_id != req.owner_user_id {
                return false;
            }
            if let Some(st) = req.scope_type
                && g.scope_type != st
            {
                return false;
            }
            if let Some(sid) = req.scope_id
                && g.scope_id != sid
            {
                return false;
            }
            if let Some(cap) = req.capability
                && !g
                    .allowed_capabilities
                    .iter()
                    .any(|c| c == "*" || c.eq_ignore_ascii_case(cap))
            {
                return false;
            }
            if req.require_browser_egress && !g.allow_browser_egress {
                return false;
            }
            if req.require_host_shell && !g.allow_host_shell {
                return false;
            }
            if req.require_file_transfer && !g.allow_file_transfer {
                return false;
            }
            true
        })
        .cloned()
}

fn denied_error_for_request(req: &GrantAuthRequest<'_>) -> ApiError {
    if req.require_host_shell {
        return ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Missing active host_machine_grant with allow_host_shell = true (host_shell_not_allowed)",
        )
        .with_details(json!({ "reason": "host_shell_not_allowed" }));
    }
    if req.require_file_transfer {
        return ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Missing active host_machine_grant with allow_file_transfer = true (file_transfer_not_allowed)",
        )
        .with_details(json!({ "reason": "file_transfer_not_allowed" }));
    }
    ApiError::forbidden(
        "env_host_machine_unauthorized",
        "No valid host_machine_grant authorizes this scope and capability",
    )
}
