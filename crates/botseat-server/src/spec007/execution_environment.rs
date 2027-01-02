//! Multi-computer execution environment CRUD (personal), internal Hub governance
//! (`sync`, `drain-switch`, `freeze-reclaim`, `freeze-employee`, `callback-verify`),
//! and controlled host machine grants (`FP-056`).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use botseat_core::enums::{
    ComputerLifecycleState, ComputerRole, EnterpriseLifecycle, SettingsNamespace,
};
use botseat_core::execution_env::validate_computer_lifecycle_transition;
use botseat_core::models::{Computer, HostMachineGrant};
use botseat_core::{AuthMode, SandboxProviderKind, new_uuid_v7};
use botseat_db::{
    ComputersRepo, HostMachineGrantsRepo, IdentityRepo, PersonalComputerRemovalOutcome,
    RuntimeRepo, decrypt_secret, encrypt_secret,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::spec007::docker_resources::{
    StoredDockerConfig, apply_docker_resource_limits, inspect_docker_resources,
    validate_docker_config,
};
use crate::state::AppState;

const DEFAULT_SEEDED_COMPUTER_NAME: &str = "Default Computer";
const MIN_COMPUTER_MEMORY_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_COMPUTER_MEMORY_LIMIT_BYTES: u64 = 512 * 1024 * 1024 * 1024;
const MIN_COMPUTER_CPU_LIMIT_CORES: f64 = 0.5;
const MAX_COMPUTER_CPU_LIMIT_CORES: f64 = 256.0;

static COMPUTER_ADMIN_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn computer_admin_http_client() -> &'static reqwest::Client {
    COMPUTER_ADMIN_HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(4))
            .pool_max_idle_per_host(8)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredComputerResourceLimits {
    #[serde(default)]
    pub cpu_limit_cores: Option<f64>,
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutComputerResourcesRequest {
    #[serde(default)]
    pub cpu_limit_cores: Option<f64>,
    #[serde(default)]
    pub memory_limit_bytes: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_nullable_opt")]
    pub docker_config: Option<Option<StoredDockerConfig>>,
}

fn read_stored_resource_limits(capabilities: &Value) -> Option<StoredComputerResourceLimits> {
    capabilities
        .get("resourceLimits")
        .and_then(|v| serde_json::from_value::<StoredComputerResourceLimits>(v.clone()).ok())
}

fn read_stored_docker_config(capabilities: &Value) -> Option<StoredDockerConfig> {
    capabilities
        .get("dockerConfig")
        .and_then(|v| serde_json::from_value::<StoredDockerConfig>(v.clone()).ok())
        .map(StoredDockerConfig::normalized)
        .filter(|cfg| !cfg.is_empty())
}

/// Idempotently seed a default personal `computers` row from `BOTSEAT_COMPUTER_URL` for
/// `owner_user_id` when that personal owner has zero registered computers yet.
///
/// Guards:
/// - Strictly skipped in enterprise spaces (computers are managed exclusively by Hub).
/// - Strictly skipped when `BOTSEAT_SANDBOX_PROVIDER=none` or `BOTSEAT_COMPUTER_URL` is unset.
/// - Never duplicates or overwrites existing personal computer records.
pub async fn ensure_default_computer_seeded(
    pool: &PgPool,
    config: &ServerConfig,
    owner_user_id: &str,
) -> ApiResult<Option<Computer>> {
    if config.is_enterprise() || config.space_env.sandbox_provider == SandboxProviderKind::None {
        return Ok(None);
    }
    let Some(base_url) = config
        .computer_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let owner = owner_user_id.trim();
    if owner.is_empty() {
        return Ok(None);
    }

    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtext('botseat_default_computer_seed'), hashtext($1))",
    )
    .bind(owner)
    .execute(&mut *tx)
    .await?;

    let has_any: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM computers WHERE owner_user_id = $1 AND enterprise_id IS NULL)",
    )
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    if has_any {
        tx.commit().await?;
        return Ok(None);
    }

    let seed_setting: Option<Value> =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = $1")
            .bind(SettingsNamespace::PersonalComputerSeed.as_str())
            .fetch_optional(&mut *tx)
            .await?;
    let dismissed = seed_setting
        .and_then(|v| {
            v.get("dismissedOwners")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().any(|item| item.as_str() == Some(owner)))
        })
        .unwrap_or(false);
    if dismissed {
        tx.commit().await?;
        return Ok(None);
    }

    let token_plain = config
        .computer_control_token
        .as_deref()
        .or(config.control_token.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let control_token_enc = match token_plain {
        Some(plain) => Some(encrypt_secret(&config.auth_secret, plain.as_bytes())?),
        None => None,
    };

    let mut caps = serde_json::Map::new();
    caps.insert(
        "providerKind".to_owned(),
        json!(config.space_env.sandbox_provider.as_str()),
    );
    caps.insert("autoSeeded".to_owned(), json!(true));
    if let Some(port_base) = config.computer_viewer_port_base.filter(|&p| p > 0) {
        caps.insert("viewerPortBase".to_owned(), json!(port_base));
    }

    let name = config
        .computer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SEEDED_COMPUTER_NAME)
        .to_owned();

    let now = Utc::now();
    let computer = Computer {
        id: new_uuid_v7(),
        owner_user_id: owner.to_owned(),
        enterprise_id: None,
        name,
        role: ComputerRole::Default,
        lifecycle_state: ComputerLifecycleState::Ready,
        isolation_rank: 0,
        base_url: base_url.to_owned(),
        control_token_enc,
        control_epoch: 1,
        capabilities: Value::Object(caps),
        browser_profile_mode: "shared".to_owned(),
        image_ref: None,
        last_heartbeat_at: Some(now),
        created_at: now,
        updated_at: now,
    };

    sqlx::query(
        r#"
        INSERT INTO computers (
            id, owner_user_id, enterprise_id, name, role, lifecycle_state, isolation_rank,
            base_url, control_token_enc, control_epoch, capabilities, browser_profile_mode,
            image_ref, last_heartbeat_at, created_at, updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7,
            $8, $9, $10, $11, $12,
            $13, $14, $15, $16
        )
        "#,
    )
    .bind(computer.id)
    .bind(&computer.owner_user_id)
    .bind(&computer.enterprise_id)
    .bind(&computer.name)
    .bind(computer.role.as_str())
    .bind(computer.lifecycle_state.as_str())
    .bind(computer.isolation_rank)
    .bind(&computer.base_url)
    .bind(&computer.control_token_enc)
    .bind(computer.control_epoch)
    .bind(&computer.capabilities)
    .bind(&computer.browser_profile_mode)
    .bind(&computer.image_ref)
    .bind(computer.last_heartbeat_at)
    .bind(computer.created_at)
    .bind(computer.updated_at)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some(computer))
}

/// Resolve the personal local owner (or `"local-owner"` when auth is disabled) and
/// idempotently seed the default computer from `BOTSEAT_COMPUTER_URL`.
pub async fn ensure_default_computer_seeded_for_personal_owner(
    pool: &PgPool,
    config: &ServerConfig,
) -> ApiResult<Option<Computer>> {
    if config.is_enterprise()
        || config.space_env.sandbox_provider == SandboxProviderKind::None
        || config
            .computer_base_url
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        return Ok(None);
    }

    let owner_id = match IdentityRepo::new(pool.clone()).get_local_owner().await? {
        Some(owner) => owner.id,
        None if config.effective_auth_mode() == AuthMode::Disabled => "local-owner".to_owned(),
        None => return Ok(None),
    };

    ensure_default_computer_seeded(pool, config, &owner_id).await
}

/// Deserialize an optional nullable JSON field (`missing` -> `None`, `null` -> `Some(None)`, `val` -> `Some(Some(val))`).
fn deserialize_nullable_opt<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// External API view of a computer (NEVER leaks `baseUrl`/`endpointUrl` in enterprise mode or `controlToken` anywhere).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicComputerView {
    pub id: Uuid,
    pub name: String,
    pub role: ComputerRole,
    pub status: String,
    pub lifecycle_state: ComputerLifecycleState,
    pub isolation_rank: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    pub control_epoch: i64,
    pub capabilities: Value,
    pub browser_profile_mode: String,
    pub is_default: bool,
    pub bound_bot_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer_port_base: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_limits: Option<StoredComputerResourceLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_config: Option<StoredDockerConfig>,
    pub image_ref: Option<String>,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
}

impl PublicComputerView {
    fn from_model(c: Computer, is_enterprise: bool, bound_bot_count: i64) -> Self {
        let notes = c
            .capabilities
            .get("notes")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let viewer_port_base = c
            .capabilities
            .get("viewerPortBase")
            .and_then(|v| v.as_u64())
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0);
        let resource_limits = read_stored_resource_limits(&c.capabilities);
        let docker_config = if is_enterprise {
            None
        } else {
            read_stored_docker_config(&c.capabilities)
        };
        // Enterprise frontend MUST NEVER see internal endpointUrl/baseUrl, controlToken, or dockerConfig!
        let visible_url = if is_enterprise {
            None
        } else {
            Some(c.base_url)
        };
        let visible_capabilities = if is_enterprise {
            let mut caps = c.capabilities;
            if let Some(obj) = caps.as_object_mut() {
                obj.remove("dockerConfig");
            }
            caps
        } else {
            c.capabilities
        };
        Self {
            id: c.id,
            name: c.name,
            role: c.role,
            status: c.lifecycle_state.as_str().to_owned(),
            lifecycle_state: c.lifecycle_state,
            isolation_rank: c.isolation_rank,
            base_url: visible_url.clone(),
            endpoint_url: visible_url,
            control_epoch: c.control_epoch,
            capabilities: visible_capabilities,
            browser_profile_mode: c.browser_profile_mode,
            is_default: c.role == ComputerRole::Default,
            bound_bot_count,
            notes,
            viewer_port_base,
            resource_limits,
            docker_config,
            image_ref: c.image_ref,
            last_heartbeat_at: c.last_heartbeat_at,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateComputerRequest {
    pub name: String,
    #[serde(default)]
    pub role: Option<ComputerRole>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(alias = "endpointUrl")]
    pub base_url: String,
    #[serde(default)]
    pub control_token: Option<String>,
    #[serde(default)]
    pub isolation_rank: i32,
    #[serde(default)]
    pub browser_profile_mode: Option<String>,
    #[serde(default)]
    pub capabilities: Option<Value>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub viewer_port_base: Option<u16>,
    #[serde(default)]
    pub image_ref: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchComputerRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: Option<ComputerRole>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default, alias = "endpointUrl")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub control_token: Option<String>,
    #[serde(default)]
    pub isolation_rank: Option<i32>,
    #[serde(default)]
    pub browser_profile_mode: Option<String>,
    #[serde(default)]
    pub capabilities: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_nullable_opt")]
    pub notes: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_nullable_opt")]
    pub viewer_port_base: Option<Option<u16>>,
    #[serde(default)]
    pub image_ref: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteComputerQuery {
    #[serde(default)]
    pub reassign_to_default: bool,
}

async fn fetch_bound_bot_counts(
    pool: &sqlx::PgPool,
    owner_user_id: &str,
    is_enterprise: bool,
    computers: &[Computer],
) -> HashMap<Uuid, i64> {
    if computers.is_empty() {
        return HashMap::new();
    }
    let computer_ids: Vec<Uuid> = computers.iter().map(|c| c.id).collect();
    let space_type = if is_enterprise {
        "enterprise"
    } else {
        "personal"
    };

    let rows = sqlx::query(
        r#"
        SELECT b.target_computer_id, COUNT(*)::BIGINT AS cnt
        FROM bots b
        WHERE b.archived_at IS NULL
          AND b.status = 'active'
          AND b.space_type = $2
          AND b.enterprise_lifecycle = 'active'
          AND b.environment_mode <> 'headless_only'
          AND b.preferences->'hidden_from_sidebar' IS DISTINCT FROM 'true'::jsonb
          AND b.preferences->>'hidden_from_sidebar' IS DISTINCT FROM 'true'
          AND NOT EXISTS (
              SELECT 1 FROM subagents s
              WHERE s.child_bot_id = b.id
                AND s.child_bot_id <> s.parent_bot_id
          )
          AND NOT EXISTS (
              SELECT 1 FROM retired_agents ra
              WHERE ra.bot_id = b.id
          )
          AND b.target_computer_id = ANY($1)
          AND ($3 = FALSE OR b.owner_user_id = $4)
        GROUP BY b.target_computer_id
        "#,
    )
    .bind(&computer_ids)
    .bind(space_type)
    .bind(is_enterprise)
    .bind(owner_user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut counts = HashMap::with_capacity(computers.len());
    for row in rows {
        if let (Ok(Some(cid)), Ok(cnt)) = (
            row.try_get::<Option<Uuid>, _>("target_computer_id"),
            row.try_get::<i64, _>("cnt"),
        ) {
            counts.insert(cid, cnt);
        }
    }

    // Active top-level bots with `target_computer_id IS NULL` and a default-shared environment
    // mode implicitly run on the owner's default cloud computer. Excludes archived/non-active,
    // hidden-from-sidebar, subagent/routine temporary child session, and retired bots.
    if let Some(default_comp) = computers.iter().find(|c| c.role == ComputerRole::Default) {
        let implicit_default_cnt: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::BIGINT
            FROM bots b
            WHERE b.archived_at IS NULL
              AND b.status = 'active'
              AND b.owner_user_id = $1
              AND b.space_type = $2
              AND b.enterprise_lifecycle = 'active'
              AND b.target_computer_id IS NULL
              AND b.environment_mode NOT IN ('headless_only', 'dedicated_isolated', 'ephemeral_per_task')
              AND b.preferences->'hidden_from_sidebar' IS DISTINCT FROM 'true'::jsonb
              AND b.preferences->>'hidden_from_sidebar' IS DISTINCT FROM 'true'
              AND NOT EXISTS (
                  SELECT 1 FROM subagents s
                  WHERE s.child_bot_id = b.id
                    AND s.child_bot_id <> s.parent_bot_id
              )
              AND NOT EXISTS (
                  SELECT 1 FROM retired_agents ra
                  WHERE ra.bot_id = b.id
              )
            "#,
        )
        .bind(owner_user_id)
        .bind(space_type)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if implicit_default_cnt > 0 {
            *counts.entry(default_comp.id).or_insert(0) += implicit_default_cnt;
        }
    }

    counts
}

fn merge_capability_metadata(
    base: Value,
    notes: Option<Option<String>>,
    viewer_port_base: Option<Option<u16>>,
) -> Value {
    let mut map = match base {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    if let Some(opt_notes) = notes {
        match opt_notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(text) => {
                map.insert("notes".to_owned(), json!(text));
            }
            None => {
                map.remove("notes");
            }
        }
    }
    if let Some(opt_port) = viewer_port_base {
        match opt_port.filter(|&p| p > 0) {
            Some(port) => {
                map.insert("viewerPortBase".to_owned(), json!(port));
            }
            None => {
                map.remove("viewerPortBase");
            }
        }
    }
    Value::Object(map)
}

async fn demote_other_personal_defaults(
    pool: &sqlx::PgPool,
    owner_user_id: &str,
    keep_computer_id: Uuid,
) -> Result<(), ApiError> {
    sqlx::query(
        r#"
        UPDATE computers
        SET role = 'dedicated', updated_at = now()
        WHERE owner_user_id = $1
          AND enterprise_id IS NULL
          AND id <> $2
          AND role = 'default'
        "#,
    )
    .bind(owner_user_id)
    .bind(keep_computer_id)
    .execute(pool)
    .await
    .map_err(|e| ApiError::unavailable("db_error", e.to_string()))?;
    Ok(())
}

/// `GET /api/execution-environments`
pub async fn list_execution_environments(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let is_ent = state.config.is_enterprise();
    let list = repo
        .list_for_owner(&auth.user_id, auth.enterprise_id.as_deref())
        .await?;
    let counts = fetch_bound_bot_counts(&state.pool, &auth.user_id, is_ent, &list).await;
    let views: Vec<PublicComputerView> = list
        .into_iter()
        .map(|c| {
            let cnt = counts.get(&c.id).copied().unwrap_or(0);
            PublicComputerView::from_model(c, is_ent, cnt)
        })
        .collect();
    let serialized = serde_json::to_value(&views).unwrap_or_else(|_| json!([]));
    Ok(Json(json!({
        "environments": serialized,
        "computers": serialized,
    })))
}

/// `POST /api/execution-environments` (Personal mode only; 403 in enterprise space!)
pub async fn create_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateComputerRequest>,
) -> ApiResult<Json<PublicComputerView>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer CRUD is disabled in enterprise spaces; computers are managed by Hub",
        ));
    }
    if req.name.trim().is_empty() || req.base_url.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "name and baseUrl must not be empty",
        ));
    }

    let role = match (req.role, req.is_default) {
        (Some(explicit), _) => explicit,
        (None, Some(true)) => ComputerRole::Default,
        (None, Some(false)) => ComputerRole::Dedicated,
        (None, None) => ComputerRole::Default,
    };

    let browser_mode = match req.browser_profile_mode {
        Some(mode) if matches!(mode.as_str(), "shared" | "isolated") => mode,
        _ if role == ComputerRole::Dedicated => "isolated".to_owned(),
        _ => "shared".to_owned(),
    };
    let enc_tok = match req.control_token.as_deref().filter(|s| !s.is_empty()) {
        Some(plain) => Some(encrypt_secret(&state.config.auth_secret, plain.as_bytes())?),
        None => None,
    };
    let capabilities = merge_capability_metadata(
        req.capabilities.unwrap_or_else(|| json!({})),
        req.notes.map(Some),
        req.viewer_port_base.map(Some),
    );
    let now = Utc::now();
    let computer = Computer {
        id: new_uuid_v7(),
        owner_user_id: auth.user_id.clone(),
        enterprise_id: None,
        name: req.name.trim().to_owned(),
        role,
        lifecycle_state: ComputerLifecycleState::Ready,
        isolation_rank: req.isolation_rank.max(0),
        base_url: req.base_url.trim().to_owned(),
        control_token_enc: enc_tok,
        control_epoch: 1,
        capabilities,
        browser_profile_mode: browser_mode,
        image_ref: req.image_ref,
        last_heartbeat_at: Some(now),
        created_at: now,
        updated_at: now,
    };
    let repo = ComputersRepo::new(state.pool.clone());
    repo.insert(&computer).await?;
    if role == ComputerRole::Default {
        demote_other_personal_defaults(&state.pool, &auth.user_id, computer.id).await?;
    }
    let counts = fetch_bound_bot_counts(
        &state.pool,
        &auth.user_id,
        false,
        std::slice::from_ref(&computer),
    )
    .await;
    let bound = counts.get(&computer.id).copied().unwrap_or(0);
    Ok(Json(PublicComputerView::from_model(computer, false, bound)))
}

/// `PATCH /api/execution-environments/{id}` (Personal only; 403 in enterprise)
pub async fn patch_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<PatchComputerRequest>,
) -> ApiResult<Json<PublicComputerView>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer modification is disabled in enterprise spaces",
        ));
    }
    let repo = ComputersRepo::new(state.pool.clone());
    let existing = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if existing.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }

    let resolved_role = match (req.role, req.is_default) {
        (Some(explicit), _) => Some(explicit),
        (None, Some(true)) => Some(ComputerRole::Default),
        (None, Some(false)) => Some(ComputerRole::Dedicated),
        (None, None) => None,
    };

    let enc_tok = match req.control_token {
        Some(plain) if !plain.is_empty() => Some(Some(encrypt_secret(
            &state.config.auth_secret,
            plain.as_bytes(),
        )?)),
        Some(_) => Some(None),
        None => None,
    };

    let merged_caps =
        if req.capabilities.is_some() || req.notes.is_some() || req.viewer_port_base.is_some() {
            let base_caps = req
                .capabilities
                .unwrap_or_else(|| existing.capabilities.clone());
            Some(merge_capability_metadata(
                base_caps,
                req.notes,
                req.viewer_port_base,
            ))
        } else {
            None
        };

    let updated = repo
        .update_computer(
            id,
            req.name.as_deref().map(str::trim),
            resolved_role,
            req.base_url.as_deref().map(str::trim),
            enc_tok,
            req.isolation_rank,
            req.browser_profile_mode.as_deref(),
            merged_caps.as_ref(),
            req.image_ref.as_ref().map(|s| Some(s.as_str())),
        )
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    if resolved_role == Some(ComputerRole::Default) {
        demote_other_personal_defaults(&state.pool, &auth.user_id, updated.id).await?;
    }

    let counts = fetch_bound_bot_counts(
        &state.pool,
        &auth.user_id,
        false,
        std::slice::from_ref(&updated),
    )
    .await;
    let bound = counts.get(&updated.id).copied().unwrap_or(0);
    Ok(Json(PublicComputerView::from_model(updated, false, bound)))
}

async fn purge_per_computer_settings(pool: &PgPool, computer_id: Uuid) {
    let cid_key = computer_id.to_string();
    let repo = IdentityRepo::new(pool.clone());
    for ns in [
        SettingsNamespace::ComputerDisplay,
        SettingsNamespace::ComputerNetworkPolicy,
        SettingsNamespace::BrowserNetwork,
    ] {
        for _ in 0..3 {
            let row = match repo.get_setting(ns).await {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(
                        computer_id = %computer_id,
                        namespace = ns.as_str(),
                        error = %err,
                        "Failed reading per-computer setting during cleanup"
                    );
                    break;
                }
            };
            let mut val = row.value;
            let removed = val
                .as_object_mut()
                .map(|obj| {
                    let mut changed = false;
                    for key in ["by_computer", "byComputer"] {
                        if let Some(by_comp) = obj.get_mut(key).and_then(Value::as_object_mut)
                            && by_comp.remove(&cid_key).is_some()
                        {
                            changed = true;
                        }
                    }
                    changed
                })
                .unwrap_or(false);
            if !removed {
                break;
            }
            match repo.cas_update_setting(ns, row.version, &val).await {
                Ok(Some(_)) => break,
                Ok(None) => continue,
                Err(err) => {
                    tracing::warn!(
                        computer_id = %computer_id,
                        namespace = ns.as_str(),
                        error = %err,
                        "Failed purging per-computer setting entry"
                    );
                    break;
                }
            }
        }
    }
}

/// `DELETE /api/execution-environments/{id}` (Personal only; supports `?reassignToDefault=true`)
pub async fn delete_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(q): Query<DeleteComputerQuery>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer deletion is disabled in enterprise spaces",
        ));
    }
    let repo = ComputersRepo::new(state.pool.clone());
    match repo
        .remove_personal_computer_atomic(id, &auth.user_id, q.reassign_to_default)
        .await?
    {
        PersonalComputerRemovalOutcome::NotFound => Err(ApiError::not_found(
            "computer_not_found",
            "Computer not found",
        )),
        PersonalComputerRemovalOutcome::EnterpriseManaged => Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Enterprise-managed computers cannot be removed from personal settings",
        )),
        PersonalComputerRemovalOutcome::Forbidden => Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        )),
        PersonalComputerRemovalOutcome::InUse {
            bound_bots,
            fallback_default,
        } => {
            let bound_bots_json: Vec<Value> = bound_bots
                .iter()
                .map(|(bot_id, bot_name)| json!({ "id": bot_id, "name": bot_name }))
                .collect();
            let fallback_json = fallback_default
                .as_ref()
                .map(|c| json!({ "id": c.id, "name": c.name }));
            Err(ApiError::conflict(
                "computer_in_use",
                "Cloud computer is still bound to active bots",
            )
            .with_details(json!({
                "computerId": id,
                "boundBots": bound_bots_json,
                "fallbackDefaultComputer": fallback_json,
            })))
        }
        PersonalComputerRemovalOutcome::Deleted {
            reassigned_to,
            promoted_default_computer_id,
            vnc_revoke_bot_ids,
        } => {
            for bot_id in &vnc_revoke_bot_ids {
                let _ = state.vnc_proxy.revoke_bot(&bot_id.to_string());
            }
            let _ = state
                .host_bridge
                .browser_network
                .disconnect_computer_by_id(id)
                .await;
            purge_per_computer_settings(&state.pool, id).await;
            state.health.invalidate().await;
            Ok(Json(json!({
                "deleted": true,
                "reassignedTo": reassigned_to,
                "promotedDefaultComputerId": promoted_default_computer_id,
            })))
        }
    }
}

/// `POST /api/execution-environments/{id}/test`
pub async fn test_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if comp.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }
    let started = Instant::now();
    let mut healthy = state.computer.probe_health(&comp.base_url).await;
    let mut error: Option<String> = if healthy {
        None
    } else {
        Some("Control plane unreachable".to_owned())
    };

    // When the health endpoint is reachable, also verify the control token against an
    // authenticated endpoint so invalid/missing tokens surface immediately during test.
    if healthy {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let auth_url = format!(
            "{}/v1/system/telemetry",
            comp.base_url.trim_end_matches('/')
        );
        let mut req = client.get(&auth_url);
        if let Some(tok) = resolve_computer_token(&state, &comp) {
            req = req.bearer_auth(tok);
        }
        if let Ok(resp) = req.send().await {
            let status = resp.status();
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                healthy = false;
                error = Some(format!(
                    "Control token authentication failed (HTTP {})",
                    status.as_u16()
                ));
            }
        }
    }

    let latency_ms = started.elapsed().as_millis() as u64;
    let updated = repo.record_heartbeat(id, Utc::now(), healthy).await?;
    Ok(Json(json!({
        "computerId": id,
        "healthy": healthy,
        "latencyMs": latency_ms,
        "error": error,
        "lifecycleState": updated.map(|u| u.lifecycle_state.as_str()),
    })))
}

async fn query_computer_resources_runtime(state: &AppState, comp: &Computer) -> Value {
    let client = computer_admin_http_client();
    let base = comp.base_url.trim_end_matches('/');
    let token = resolve_computer_token(state, comp);

    let mut req = client.get(format!("{base}/v1/system/resources"));
    if let Some(tok) = token.as_deref() {
        req = req.bearer_auth(tok);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(mut body) = resp.json::<Value>().await {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("online".to_owned(), json!(true));
                }
                return body;
            }
        }
        Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
            // Older computer image without `/v1/system/resources`: fall back to `/v1/system/telemetry`
            // so the UI still displays current container memory ceiling honestly.
            let mut t_req = client.get(format!("{base}/v1/system/telemetry"));
            if let Some(tok) = token.as_deref() {
                t_req = t_req.bearer_auth(tok);
            }
            if let Ok(t_resp) = t_req.send().await
                && t_resp.status().is_success()
                && let Ok(t_body) = t_resp.json::<Value>().await
            {
                let mem_total = t_body
                    .get("resources")
                    .and_then(|r| r.get("memoryTotalBytes"))
                    .and_then(|v| v.as_u64());
                return json!({
                    "online": true,
                    "hostCpuCores": null,
                    "hostMemoryBytes": null,
                    "containerCpuLimitCores": null,
                    "containerMemoryLimitBytes": mem_total,
                    "effectiveCpuLimitCores": null,
                    "effectiveMemoryLimitBytes": mem_total,
                    "cgroupWritable": false,
                    "applyState": "unsupported",
                    "applyMessage": "The connected computer runtime does not expose /v1/system/resources yet; upgrade the cloud computer image to apply limits live.",
                });
            }
        }
        _ => {}
    }

    json!({
        "online": false,
        "hostCpuCores": null,
        "hostMemoryBytes": null,
        "containerCpuLimitCores": null,
        "containerMemoryLimitBytes": null,
        "effectiveCpuLimitCores": null,
        "effectiveMemoryLimitBytes": null,
        "cgroupWritable": false,
        "applyState": "pending",
        "applyMessage": "Cloud computer is currently unreachable; saved limits will be synced once it is online.",
    })
}

async fn push_computer_resources_runtime(
    state: &AppState,
    comp: &Computer,
    limits: &StoredComputerResourceLimits,
) -> Value {
    let client = computer_admin_http_client();
    let base = comp.base_url.trim_end_matches('/');
    let token = resolve_computer_token(state, comp);

    let mut req = client
        .put(format!("{base}/v1/system/resources"))
        .json(&json!({
            "cpuLimitCores": limits.cpu_limit_cores,
            "memoryLimitBytes": limits.memory_limit_bytes,
        }));
    if let Some(tok) = token.as_deref() {
        req = req.bearer_auth(tok);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(mut body) = resp.json::<Value>().await {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("online".to_owned(), json!(true));
                }
                return body;
            }
            json!({
                "online": true,
                "cgroupWritable": false,
                "applyState": "applied",
                "applyMessage": null,
            })
        }
        Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
            query_computer_resources_runtime(state, comp).await
        }
        Ok(resp) => {
            let status = resp.status();
            let msg = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned))
                .unwrap_or_else(|| format!("Computer returned HTTP {}", status.as_u16()));
            json!({
                "online": true,
                "cgroupWritable": false,
                "applyState": "error",
                "applyMessage": msg,
            })
        }
        Err(_) => json!({
            "online": false,
            "cgroupWritable": false,
            "applyState": "pending",
            "applyMessage": "Saved on server; cloud computer is currently unreachable.",
        }),
    }
}

/// `GET /api/execution-environments/{id}/resources`
pub async fn get_execution_environment_resources(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if comp.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }
    let stored = read_stored_resource_limits(&comp.capabilities);
    let stored_docker = if state.config.is_enterprise() {
        None
    } else {
        read_stored_docker_config(&comp.capabilities)
    };
    let runtime = query_computer_resources_runtime(&state, &comp).await;
    let runtime_container_id = runtime.get("containerId").and_then(Value::as_str);
    let docker = if state.config.is_enterprise() {
        Value::Null
    } else {
        let info =
            inspect_docker_resources(stored_docker.as_ref(), runtime_container_id, &comp.base_url)
                .await;
        serde_json::to_value(info).unwrap_or(Value::Null)
    };
    let (cpu_limit_cores, memory_limit_bytes, updated_at) = if let Some(s) = stored.as_ref() {
        // Explicit server-stored record (including `null` for unlimited) takes precedence over
        // potentially stale runtime values.
        (
            s.cpu_limit_cores,
            s.memory_limit_bytes,
            s.updated_at.map(|ts| json!(ts)).unwrap_or(Value::Null),
        )
    } else {
        (
            runtime
                .get("cpuLimitCores")
                .and_then(|v| v.as_f64())
                .or_else(|| docker.get("cpuCores").and_then(|v| v.as_f64())),
            runtime
                .get("memoryLimitBytes")
                .and_then(|v| v.as_u64())
                .or_else(|| docker.get("memoryBytes").and_then(|v| v.as_u64())),
            runtime.get("updatedAt").cloned().unwrap_or(Value::Null),
        )
    };

    Ok(Json(json!({
        "computerId": comp.id,
        "cpuLimitCores": cpu_limit_cores,
        "memoryLimitBytes": memory_limit_bytes,
        "updatedAt": updated_at,
        "editable": !state.config.is_enterprise(),
        "dockerConfig": stored_docker,
        "docker": docker,
        "runtime": runtime,
    })))
}

/// `PUT /api/execution-environments/{id}/resources` (Personal only; 403 in enterprise)
pub async fn put_execution_environment_resources(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<PutComputerResourcesRequest>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer modification is disabled in enterprise spaces",
        ));
    }
    if let Some(cpu) = req.cpu_limit_cores
        && (!cpu.is_finite()
            || !(MIN_COMPUTER_CPU_LIMIT_CORES..=MAX_COMPUTER_CPU_LIMIT_CORES).contains(&cpu))
    {
        return Err(ApiError::bad_request(
            "invalid_resource_limits",
            format!(
                "cpuLimitCores must be between {MIN_COMPUTER_CPU_LIMIT_CORES} and {MAX_COMPUTER_CPU_LIMIT_CORES} (or null for unlimited)"
            ),
        ));
    }
    if let Some(mem) = req.memory_limit_bytes
        && !(MIN_COMPUTER_MEMORY_LIMIT_BYTES..=MAX_COMPUTER_MEMORY_LIMIT_BYTES).contains(&mem)
    {
        return Err(ApiError::bad_request(
            "invalid_resource_limits",
            "memoryLimitBytes must be between 512 MiB and 512 GiB (or null for container default)",
        ));
    }
    let normalized_docker_patch = match req.docker_config {
        Some(Some(raw)) => {
            let norm = raw.normalized();
            validate_docker_config(&norm)
                .map_err(|msg| ApiError::bad_request("invalid_docker_config", msg))?;
            Some(Some(norm))
        }
        Some(None) => Some(None),
        None => None,
    };

    let repo = ComputersRepo::new(state.pool.clone());
    let existing = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if existing.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }

    let next_limits = StoredComputerResourceLimits {
        cpu_limit_cores: req.cpu_limit_cores.map(|v| (v * 100.0).round() / 100.0),
        memory_limit_bytes: req.memory_limit_bytes,
        updated_at: Some(Utc::now()),
    };

    let effective_docker_cfg = match normalized_docker_patch {
        Some(Some(cfg)) if !cfg.is_empty() => Some(cfg),
        Some(_) => None,
        None => read_stored_docker_config(&existing.capabilities),
    };

    let mut caps_map = match existing.capabilities.clone() {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    caps_map.insert(
        "resourceLimits".to_owned(),
        serde_json::to_value(&next_limits).unwrap_or_else(|_| json!({})),
    );
    match &effective_docker_cfg {
        Some(cfg) => {
            caps_map.insert(
                "dockerConfig".to_owned(),
                serde_json::to_value(cfg).unwrap_or_else(|_| json!({})),
            );
        }
        None => {
            caps_map.remove("dockerConfig");
        }
    }
    let updated_caps = Value::Object(caps_map);

    let updated = repo
        .update_computer(
            id,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&updated_caps),
            None,
        )
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    // Probe containerId once if containerName wasn't explicitly configured.
    let discovered_container_id = if effective_docker_cfg
        .as_ref()
        .and_then(|c| c.container_name.as_deref())
        .is_none()
    {
        query_computer_resources_runtime(&state, &updated)
            .await
            .get("containerId")
            .and_then(Value::as_str)
            .map(str::to_owned)
    } else {
        None
    };

    // 1. Apply live Docker container limits (`docker update`) + Compose YAML first so the container
    //    cgroup reflects the new ceiling immediately before `botseat-computer` refreshes its view.
    let docker_view = apply_docker_resource_limits(
        effective_docker_cfg.as_ref(),
        discovered_container_id.as_deref(),
        &updated.base_url,
        next_limits.cpu_limit_cores,
        next_limits.memory_limit_bytes,
    )
    .await;

    // 2. Push updated limits to `botseat-computer` so telemetry cache invalidates & slot budgets sync.
    let runtime = push_computer_resources_runtime(&state, &updated, &next_limits).await;

    Ok(Json(json!({
        "computerId": updated.id,
        "cpuLimitCores": next_limits.cpu_limit_cores,
        "memoryLimitBytes": next_limits.memory_limit_bytes,
        "updatedAt": next_limits.updated_at,
        "editable": true,
        "dockerConfig": effective_docker_cfg,
        "docker": docker_view,
        "runtime": runtime,
    })))
}

fn infer_os_family(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.contains("ubuntu") {
        "ubuntu"
    } else if lower.contains("debian") {
        "debian"
    } else if lower.contains("alpine") {
        "alpine"
    } else if lower.contains("fedora") || lower.contains("centos") || lower.contains("rhel") {
        "fedora"
    } else if lower.contains("arch") {
        "arch"
    } else if lower.contains("mac") || lower.contains("darwin") {
        "macos"
    } else if lower.contains("win") {
        "windows"
    } else {
        "linux"
    }
}

fn normalize_telemetry_os(raw: Option<&Value>, explicit_arch: Option<&str>) -> Value {
    match raw {
        Some(Value::Object(obj)) => {
            let mut out = obj.clone();
            if out.get("family").is_none()
                && let Some(name) = out.get("name").and_then(|v| v.as_str())
            {
                out.insert("family".to_owned(), json!(infer_os_family(name)));
            }
            if out.get("arch").is_none()
                && let Some(arch) = explicit_arch.map(str::trim).filter(|s| !s.is_empty())
            {
                out.insert("arch".to_owned(), json!(arch));
            }
            Value::Object(out)
        }
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let trimmed = s.trim();
            let parsed_arch = explicit_arch
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    trimmed
                        .split_once('-')
                        .map(|(_, right)| right.trim().to_owned())
                        .filter(|right| {
                            matches!(
                                right.to_ascii_lowercase().as_str(),
                                "x86_64" | "amd64" | "x64" | "aarch64" | "arm64"
                            )
                        })
                });
            let family = infer_os_family(trimmed);
            json!({
                "name": trimmed,
                "family": family,
                "arch": parsed_arch,
            })
        }
        _ => Value::Null,
    }
}

/// `GET /api/execution-environments/telemetry`
pub async fn get_execution_environments_telemetry(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comps = repo
        .list_for_owner(&auth.user_id, auth.enterprise_id.as_deref())
        .await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut items = Vec::with_capacity(comps.len());
    for c in comps {
        let tok = resolve_computer_token(&state, &c);
        let url = format!("{}/v1/system/telemetry", c.base_url.trim_end_matches('/'));
        let mut req = client.get(&url);
        if let Some(t) = tok {
            req = req.bearer_auth(t);
        }
        let telemetry = match req.send().await {
            Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
            _ => None,
        };
        let explicit_arch = telemetry
            .as_ref()
            .and_then(|t| t.get("arch"))
            .and_then(|v| v.as_str());
        let os =
            normalize_telemetry_os(telemetry.as_ref().and_then(|t| t.get("os")), explicit_arch);
        let resources = telemetry
            .as_ref()
            .and_then(|t| t.get("resources"))
            .cloned()
            .unwrap_or(Value::Null);
        items.push(json!({
            "computerId": c.id,
            "name": c.name,
            "lifecycleState": c.lifecycle_state.as_str(),
            "os": os,
            "resources": resources,
            "telemetry": telemetry,
        }));
    }
    Ok(Json(json!({ "items": items })))
}

// --- Internal Hub Governance Endpoints (`/api/internal/execution-environments/*`) ---

/// `GET /api/internal/execution-environments`
pub async fn internal_list_execution_environments(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let list = repo.list_all().await?;
    Ok(Json(json!({ "environments": list })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubAllocationItem {
    pub id: Uuid,
    pub owner_user_id: String,
    pub enterprise_id: String,
    pub name: String,
    pub role: ComputerRole,
    pub lifecycle_state: ComputerLifecycleState,
    pub isolation_rank: i32,
    pub base_url: String,
    #[serde(default)]
    pub control_token: Option<String>,
    #[serde(default = "default_epoch")]
    pub control_epoch: i64,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub browser_profile_mode: Option<String>,
    #[serde(default)]
    pub image_ref: Option<String>,
    pub allocation_revision: i64,
}

fn default_epoch() -> i64 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSyncRequest {
    pub allocations: Vec<HubAllocationItem>,
}

/// `POST /api/internal/execution-environments/sync` (enforces monotonic `allocationRevision`).
pub async fn internal_sync_execution_environments(
    State(state): State<AppState>,
    Json(req): Json<HubSyncRequest>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let mut applied = Vec::new();
    let mut skipped_stale = Vec::new();

    for item in req.allocations {
        let mut caps = if item.capabilities.is_object() {
            item.capabilities
        } else {
            json!({})
        };
        if let Some(obj) = caps.as_object_mut() {
            obj.insert(
                "allocationRevision".to_owned(),
                json!(item.allocation_revision),
            );
        }
        let enc_tok = match item.control_token.as_deref().filter(|s| !s.is_empty()) {
            Some(plain) => Some(encrypt_secret(&state.config.auth_secret, plain.as_bytes())?),
            None => None,
        };
        let bpm = if item.role == ComputerRole::Dedicated {
            "isolated".to_owned()
        } else {
            item.browser_profile_mode
                .unwrap_or_else(|| "shared".to_owned())
        };
        let now = Utc::now();
        let comp = Computer {
            id: item.id,
            owner_user_id: item.owner_user_id,
            enterprise_id: Some(item.enterprise_id),
            name: item.name,
            role: item.role,
            lifecycle_state: item.lifecycle_state,
            isolation_rank: item.isolation_rank,
            base_url: item.base_url,
            control_token_enc: enc_tok,
            control_epoch: item.control_epoch.max(1),
            capabilities: caps,
            browser_profile_mode: bpm,
            image_ref: item.image_ref,
            last_heartbeat_at: None,
            created_at: now,
            updated_at: now,
        };
        if repo
            .upsert_enterprise_allocation(&comp, item.allocation_revision)
            .await?
        {
            applied.push(item.id);
        } else {
            skipped_stale.push(item.id);
        }
    }

    Ok(Json(json!({
        "applied": applied,
        "skippedStale": skipped_stale,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainSwitchRequest {
    pub old_computer_id: Uuid,
    #[serde(default)]
    pub new_computer_id: Option<Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/internal/execution-environments/drain-switch` (`FP-056` §2.3.4).
pub async fn internal_drain_switch(
    State(state): State<AppState>,
    Json(req): Json<DrainSwitchRequest>,
) -> ApiResult<Json<Value>> {
    let comp_repo = ComputersRepo::new(state.pool.clone());
    let rt_repo = RuntimeRepo::new(state.pool.clone());

    let old_comp = comp_repo
        .get_by_id(req.old_computer_id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Old computer not found"))?;
    validate_computer_lifecycle_transition(
        old_comp.lifecycle_state,
        ComputerLifecycleState::Draining,
    )?;

    // 1. Transition old computer to `draining` and bump `control_epoch` to fence stale callbacks.
    let drained_comp = comp_repo
        .set_lifecycle_state(req.old_computer_id, ComputerLifecycleState::Draining, true)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Old computer not found"))?;

    // 2. Revoke active VNC viewers for all bound bots.
    let bound_bots = comp_repo
        .list_bound_bots_preservation(req.old_computer_id)
        .await?;
    let mut revoked_vnc = 0usize;
    for b in &bound_bots {
        revoked_vnc += state.vnc_proxy.revoke_bot(&b.bot_id.to_string());
    }

    // 3. Call old computer's `POST /v1/runtime/drain` carrying new `X-BotSeat-Control-Epoch`.
    let _ = call_computer_post(
        &state,
        &drained_comp,
        "/v1/runtime/drain",
        json!({
            "mode": "drain",
            "controlTokenEpoch": drained_comp.control_epoch,
            "reason": req.reason.clone().unwrap_or_else(|| "drain_switch".to_owned()),
        }),
    )
    .await;

    // 4. Mark any unconfirmed external side effects as `pending_verify` (NEVER replay blindly!).
    let pending_verify_count = rt_repo
        .mark_computer_inflight_side_effects_pending(req.old_computer_id)
        .await?;

    // 5. Mark old computer `revoked`.
    let revoked_comp = comp_repo
        .set_lifecycle_state(req.old_computer_id, ComputerLifecycleState::Revoked, false)
        .await?
        .unwrap_or(drained_comp);

    // 6. Reassign bots only if new target computer is `ready`.
    let mut reassigned = 0u64;
    if let Some(new_id) = req.new_computer_id {
        let new_comp = comp_repo
            .get_by_id(new_id)
            .await?
            .ok_or_else(|| ApiError::not_found("computer_not_found", "New computer not found"))?;
        if new_comp.lifecycle_state != ComputerLifecycleState::Ready {
            return Err(ApiError::conflict(
                "env_dedicated_unavailable",
                "Target replacement computer is not ready",
            ));
        }
        reassigned = comp_repo.reassign_bots(req.old_computer_id, new_id).await?;
    }

    Ok(Json(json!({
        "oldComputerId": revoked_comp.id,
        "lifecycleState": revoked_comp.lifecycle_state.as_str(),
        "controlEpoch": revoked_comp.control_epoch,
        "revokedVncConnections": revoked_vnc,
        "pendingVerificationSideEffects": pending_verify_count,
        "reassignedBots": reassigned,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeReclaimRequest {
    pub computer_id: Uuid,
    #[serde(default)]
    pub departing_user_id: Option<String>,
    #[serde(default)]
    pub clear_client_certificates: bool,
}

/// `POST /api/internal/execution-environments/freeze-reclaim` (`FP-056` §2.3.4).
///
/// Enforces the handover preservation gate (`409 preservation_required`) and never marks
/// `reclaimed` if `wipe-user-state` fails.
pub async fn internal_freeze_reclaim(
    State(state): State<AppState>,
    Json(req): Json<FreezeReclaimRequest>,
) -> ApiResult<Json<Value>> {
    let comp_repo = ComputersRepo::new(state.pool.clone());
    let comp = comp_repo
        .get_by_id(req.computer_id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    // 1. Freeze immediately and increment control_epoch.
    let frozen = comp_repo
        .set_lifecycle_state(comp.id, ComputerLifecycleState::Frozen, true)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    // 2. Check all bound enterprise bots for handover preservation!
    let bound = comp_repo.list_bound_bots_preservation(comp.id).await?;
    let mut unpreserved_bot_ids = Vec::new();
    let mut has_transferred_bots = false;
    let mut departing_bot_ids = Vec::new();

    for b in &bound {
        let _ = state.vnc_proxy.revoke_bot(&b.bot_id.to_string());
        match b.enterprise_lifecycle {
            EnterpriseLifecycle::Frozen | EnterpriseLifecycle::HandoverPending => {
                if !b.has_handover_manifest {
                    unpreserved_bot_ids.push(b.bot_id);
                }
            }
            EnterpriseLifecycle::Transferred => {
                has_transferred_bots = true;
            }
            EnterpriseLifecycle::Active => {}
        }
        if req
            .departing_user_id
            .as_deref()
            .is_some_and(|u| u == b.owner_user_id)
            && b.enterprise_lifecycle != EnterpriseLifecycle::Transferred
        {
            departing_bot_ids.push(b.bot_id.to_string());
        }
    }

    if !unpreserved_bot_ids.is_empty() {
        return Err(ApiError::conflict(
            "preservation_required",
            "Cannot reclaim computer while bound enterprise bots lack handover preservation manifests",
        )
        .with_details(json!({
            "computerId": comp.id,
            "unpreservedBotIds": unpreserved_bot_ids,
        })));
    }

    // 3. Move to `revoked` and execute wipe-user-state on computer (`bots_only` if transferred bots exist!).
    let revoked = comp_repo
        .set_lifecycle_state(comp.id, ComputerLifecycleState::Revoked, false)
        .await?
        .unwrap_or(frozen);

    let wipe_body = if has_transferred_bots && !departing_bot_ids.is_empty() {
        json!({
            "mode": "bots_only",
            "botIds": departing_bot_ids,
            "controlTokenEpoch": revoked.control_epoch,
            "clearClientCertificates": req.clear_client_certificates,
        })
    } else if has_transferred_bots {
        // Transferred bots exist and no departing bots left -> cannot wipe_all!
        return Err(ApiError::conflict(
            "preservation_required",
            "Transferred enterprise bots remain bound; refusing destructive wipe_all",
        ));
    } else {
        json!({
            "mode": "wipe_all",
            "controlTokenEpoch": revoked.control_epoch,
            "clearClientCertificates": req.clear_client_certificates,
        })
    };

    let wipe_resp =
        call_computer_post(&state, &revoked, "/v1/runtime/wipe-user-state", wipe_body).await?;
    let wiped_ok = wipe_resp
        .get("wiped")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !wiped_ok {
        return Err(ApiError::custom(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "env_wipe_failed",
            "Computer state wipe failed; refusing to report reclaim_ready",
            true,
        )
        .with_details(wipe_resp));
    }

    // 4. Only mark `reclaimed` after verified wipe success!
    let reclaimed = comp_repo
        .set_lifecycle_state(comp.id, ComputerLifecycleState::Reclaimed, false)
        .await?
        .unwrap_or(revoked);

    Ok(Json(json!({
        "computerId": reclaimed.id,
        "lifecycleState": reclaimed.lifecycle_state.as_str(),
        "reclaimReady": true,
        "controlEpoch": reclaimed.control_epoch,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeEmployeeRequest {
    pub owner_user_id: String,
    pub enterprise_id: String,
}

/// `POST /api/internal/execution-environments/freeze-employee`
pub async fn internal_freeze_employee(
    State(state): State<AppState>,
    Json(req): Json<FreezeEmployeeRequest>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comps = repo
        .list_for_owner(&req.owner_user_id, Some(&req.enterprise_id))
        .await?;
    let mut frozen_ids = Vec::new();
    for c in comps {
        if c.lifecycle_state != ComputerLifecycleState::Reclaimed {
            let _ = repo
                .set_lifecycle_state(c.id, ComputerLifecycleState::Frozen, true)
                .await?;
            frozen_ids.push(c.id);
        }
    }
    // Cascade-revoke all host machines & grants owned by the frozen/offboarding employee (`FP-091`)
    let hm_repo = HostMachineGrantsRepo::new(state.pool.clone());
    let revoked_mids = hm_repo.revoke_all_for_owner(&req.owner_user_id).await?;
    state
        .host_bridge
        .cascade_revoke_machines(&revoked_mids, "employee_frozen")
        .await;
    Ok(Json(json!({
        "frozenComputerIds": frozen_ids,
        "revokedHostMachineIds": revoked_mids,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallbackVerifyRequest {
    pub computer_id: Uuid,
    pub control_epoch: i64,
}

/// `POST /api/internal/execution-environments/callback-verify` — rejects stale callbacks (`409`).
pub async fn internal_callback_verify(
    State(state): State<AppState>,
    Json(req): Json<CallbackVerifyRequest>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(req.computer_id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if req.control_epoch < comp.control_epoch
        || matches!(
            comp.lifecycle_state,
            ComputerLifecycleState::Revoked | ComputerLifecycleState::Reclaimed
        )
    {
        return Err(ApiError::conflict(
            "env_control_token_epoch_stale",
            format!(
                "Callback epoch {} rejected; computer '{}' is at epoch {} ({})",
                req.control_epoch,
                comp.id,
                comp.control_epoch,
                comp.lifecycle_state.as_str()
            ),
        ));
    }
    Ok(Json(json!({
        "accepted": true,
        "computerId": comp.id,
        "controlEpoch": comp.control_epoch,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMachinePolicyPatch {
    pub enabled: bool,
}

/// `PATCH /api/internal/execution-environments/host-machine-policy`
pub async fn internal_patch_host_machine_policy(
    State(state): State<AppState>,
    Json(req): Json<HostMachinePolicyPatch>,
) -> ApiResult<Json<Value>> {
    let id_repo = botseat_db::IdentityRepo::new(state.pool.clone());
    let updated = id_repo
        .upsert_setting(
            botseat_core::enums::SettingsNamespace::Features,
            &json!({ "enterpriseHostMachinesAllowed": req.enabled }),
        )
        .await?;
    if !req.enabled {
        // Policy turned off: revoke all grants globally & cascade-disconnect all active channels!
        let hm_repo = HostMachineGrantsRepo::new(state.pool.clone());
        let affected = hm_repo.revoke_all_grants_globally().await?;
        state
            .host_bridge
            .cascade_revoke_machines(&affected, "policy_disabled")
            .await;
        crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
            &state.pool,
            "env.host_machine_policy_disabled",
            None,
            json!({ "revokedMachines": affected.len() }),
        )
        .await;
    }
    Ok(Json(json!({
        "enterpriseHostMachinesAllowed": req.enabled,
        "version": updated.version,
    })))
}

/// `POST /api/internal/execution-environments/{id}/health-probe`
pub async fn internal_health_probe(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    let healthy = state.computer.probe_health(&comp.base_url).await;
    let updated = repo.record_heartbeat(id, Utc::now(), healthy).await?;
    Ok(Json(json!({
        "computerId": id,
        "healthy": healthy,
        "lifecycleState": updated.map(|u| u.lifecycle_state.as_str()),
    })))
}

// --- Controlled Host Machine Grants (`/api/host-machine-grants`) ---

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateHostGrantRequest {
    pub machine_id: Uuid,
    pub scope_type: String,
    pub scope_id: String,
    #[serde(default)]
    pub allowed_capabilities: Vec<String>,
    #[serde(default)]
    pub allow_browser_egress: bool,
    #[serde(default)]
    pub allow_host_shell: bool,
    #[serde(default)]
    pub allow_file_transfer: bool,
    #[serde(default)]
    pub allow_screen_control: bool,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListHostGrantsQuery {
    #[serde(default)]
    pub machine_id: Option<Uuid>,
    #[serde(default)]
    pub include_revoked: bool,
}

/// `GET /api/host-machine-grants`
pub async fn list_host_machine_grants(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ListHostGrantsQuery>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine_pk = match q.machine_id {
        Some(mid) => repo.get_host_machine_by_any_id(mid).await?.map(|m| m.id),
        None => None,
    };
    let grants = repo
        .list_grants_filtered(&auth.user_id, machine_pk, q.include_revoked)
        .await?;
    Ok(Json(json!({ "grants": grants })))
}

/// `POST /api/host-machine-grants`
pub async fn create_host_machine_grant(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateHostGrantRequest>,
) -> ApiResult<Json<HostMachineGrant>> {
    if state.config.is_enterprise()
        && !crate::host_bridge::grants::HostMachineGrantService::is_enterprise_host_machine_allowed(
            &state.pool,
            true,
        )
        .await?
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Enterprise host-machine policy is disabled",
        ));
    }
    if !matches!(req.scope_type.as_str(), "task" | "bot") || req.scope_id.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_grant_scope",
            "scopeType must be 'task' or 'bot' with a non-empty scopeId",
        ));
    }
    if req.allowed_capabilities.is_empty() && !req.allow_screen_control {
        return Err(ApiError::bad_request(
            "invalid_grant_capabilities",
            "allowedCapabilities must not be empty",
        ));
    }
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(req.machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("host_machine_not_found", "Host machine not found"))?;
    if machine.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Not owner of this host machine",
        ));
    }
    if req.scope_type == "bot"
        && let Ok(bot_uuid) = Uuid::parse_str(req.scope_id.trim())
        && let Some(bot_owner) =
            sqlx::query_scalar::<_, String>("SELECT owner_user_id FROM bots WHERE id = $1")
                .bind(bot_uuid)
                .fetch_optional(&state.pool)
                .await?
        && bot_owner != machine.owner_user_id
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Target bot does not belong to the owner of this host machine",
        ));
    }

    let mut caps = Vec::new();
    for c in req.allowed_capabilities {
        let trimmed = c.trim();
        if !trimmed.is_empty() && !caps.iter().any(|existing| existing == trimmed) {
            caps.push(trimmed.to_owned());
        }
    }
    if req.allow_screen_control
        && !caps.iter().any(|c| {
            c == "*"
                || c.eq_ignore_ascii_case("HostScreen")
                || c.eq_ignore_ascii_case("screen_control")
                || c.eq_ignore_ascii_case("allow_screen_control")
        })
    {
        caps.push("HostScreen".to_owned());
    }
    if caps.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_grant_capabilities",
            "allowedCapabilities must contain at least one non-empty capability",
        ));
    }

    let now = Utc::now();
    // Spec 017: enforce granular `host_bridge.*` grant capabilities & clamp TTL.
    let max_ttl_hours = state.enterprise_policy.check_host_bridge(
        state.config.is_enterprise(),
        botseat_core::enterprise::HostBridgeOp::CreateGrant {
            scope: req.scope_type.as_str(),
            requested_capabilities: &caps,
            allow_shell: req.allow_host_shell,
            allow_file_transfer: req.allow_file_transfer,
            allow_browser_egress: req.allow_browser_egress,
            is_permanent: req.expires_at.is_none(),
        },
    )?;
    let clamped_expires_at = match (req.expires_at, max_ttl_hours) {
        (Some(exp), Some(max_h)) => {
            let max_exp = now + chrono::Duration::hours(i64::from(max_h));
            Some(exp.min(max_exp))
        }
        (None, Some(max_h)) if state.config.is_enterprise() => {
            Some(now + chrono::Duration::hours(i64::from(max_h)))
        }
        (exp, _) => exp,
    };
    let grant = HostMachineGrant {
        id: new_uuid_v7(),
        machine_id: machine.id,
        owner_user_id: auth.user_id,
        scope_type: req.scope_type,
        scope_id: req.scope_id,
        allowed_capabilities: caps,
        allow_browser_egress: req.allow_browser_egress,
        allow_host_shell: req.allow_host_shell,
        allow_file_transfer: req.allow_file_transfer,
        expires_at: clamped_expires_at,
        revoked_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_grant(&grant).await?;

    let audit_payload =
        crate::host_bridge::grants::HostMachineGrantService::sanitized_grant_audit_payload(
            &grant,
            machine.machine_id,
        );
    crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
        &state.pool,
        "env.host_machine_grant_created",
        Some(grant.id.to_string()),
        audit_payload,
    )
    .await;

    Ok(Json(grant))
}

/// `DELETE /api/host-machine-grants/{id}`
pub async fn revoke_host_machine_grant(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let revoked_opt = repo.revoke_grant_returning(id, &auth.user_id).await?;
    let Some((grant, external_machine_id)) = revoked_opt else {
        return Err(ApiError::not_found(
            "host_machine_grant_not_found",
            "Host machine grant not found",
        ));
    };

    // Second-level cascade revocation across relay, browser egress, screen stream, and FP-098 jobs/transfers!
    state
        .host_bridge
        .cascade_revoke_machine(external_machine_id, "grant_revoked")
        .await;

    let audit_payload =
        crate::host_bridge::grants::HostMachineGrantService::sanitized_grant_audit_payload(
            &grant,
            external_machine_id,
        );
    crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
        &state.pool,
        "env.host_machine_grant_revoked",
        Some(grant.id.to_string()),
        audit_payload,
    )
    .await;

    Ok(Json(json!({
        "revoked": true,
        "grantId": grant.id,
        "machineId": external_machine_id,
        "revokedAt": grant.revoked_at,
    })))
}

pub(crate) fn resolve_computer_token(state: &AppState, comp: &Computer) -> Option<String> {
    if let Some(enc) = comp.control_token_enc.as_deref()
        && let Ok(plain) = decrypt_secret(&state.config.auth_secret, enc)
        && let Ok(s) = String::from_utf8(plain)
        && !s.is_empty()
    {
        return Some(s);
    }
    state.config.computer_control_token.clone()
}

async fn call_computer_post(
    state: &AppState,
    comp: &Computer,
    path: &str,
    body: Value,
) -> ApiResult<Value> {
    let url = format!("{}{}", comp.base_url.trim_end_matches('/'), path);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut req = client
        .post(&url)
        .header("X-BotSeat-Control-Epoch", comp.control_epoch.to_string())
        .json(&body);
    if let Some(tok) = resolve_computer_token(state, comp) {
        req = req.bearer_auth(tok);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::unavailable(
            "computer_unreachable",
            format!("Computer call to '{url}' failed: {e}"),
        )
    })?;
    let val = resp
        .json::<Value>()
        .await
        .unwrap_or_else(|_| json!({ "wiped": false, "error": "invalid_json" }));
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_patch_requests_accept_endpoint_url_alias_and_viewer_port_base() {
        let created: CreateComputerRequest = serde_json::from_value(json!({
            "name": "Debug Box",
            "endpointUrl": "http://10.255.0.45:28790",
            "controlToken": "tok-123",
            "browserProfileMode": "shared",
            "isDefault": true,
            "notes": "Unraid debug",
            "viewerPortBase": 6400
        }))
        .unwrap();
        assert_eq!(created.base_url, "http://10.255.0.45:28790");
        assert_eq!(created.is_default, Some(true));
        assert_eq!(created.notes.as_deref(), Some("Unraid debug"));
        assert_eq!(created.viewer_port_base, Some(6400));

        let patch_clear: PatchComputerRequest = serde_json::from_value(json!({
            "endpointUrl": "http://10.255.0.45:28790",
            "notes": null,
            "viewerPortBase": null
        }))
        .unwrap();
        assert_eq!(
            patch_clear.base_url.as_deref(),
            Some("http://10.255.0.45:28790")
        );
        assert_eq!(patch_clear.notes, Some(None));
        assert_eq!(patch_clear.viewer_port_base, Some(None));

        let patch_omit: PatchComputerRequest = serde_json::from_value(json!({
            "isDefault": true
        }))
        .unwrap();
        assert_eq!(patch_omit.notes, None);
        assert_eq!(patch_omit.viewer_port_base, None);
    }

    #[test]
    fn capability_metadata_merges_and_clears_notes_and_viewer_port_base() {
        let merged = merge_capability_metadata(
            json!({ "providerKind": "docker" }),
            Some(Some("Unraid".to_owned())),
            Some(Some(6400)),
        );
        assert_eq!(merged["providerKind"], "docker");
        assert_eq!(merged["notes"], "Unraid");
        assert_eq!(merged["viewerPortBase"], 6400);

        let cleared = merge_capability_metadata(merged, Some(None), Some(None));
        assert_eq!(cleared["providerKind"], "docker");
        assert!(cleared.get("notes").is_none());
        assert!(cleared.get("viewerPortBase").is_none());
    }

    #[test]
    fn telemetry_os_string_normalizes_to_structured_object() {
        let os = normalize_telemetry_os(Some(&json!("linux-x86_64")), None);
        assert_eq!(os["name"], "linux-x86_64");
        assert_eq!(os["family"], "linux");
        assert_eq!(os["arch"], "x86_64");

        let debian =
            normalize_telemetry_os(Some(&json!("Debian GNU/Linux 13 (trixie)")), Some("x86_64"));
        assert_eq!(debian["name"], "Debian GNU/Linux 13 (trixie)");
        assert_eq!(debian["family"], "debian");
        assert_eq!(debian["arch"], "x86_64");
    }
}
