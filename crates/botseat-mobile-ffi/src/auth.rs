//! Minimal authentication (`POST /api/v0/auth/login`, `POST /api/v0/auth/sign-out`) and
//! bootstrap snapshot (`GET /api/v0/client-bootstrap`, also acting as session validation).

use std::time::Duration;

use reqwest::Method;
use serde_json::json;

use crate::error::MobileError;
use crate::fingerprint::compute_space_partition_key;
use crate::http_client::MobileHttpClient;
use crate::storage::StorageManager;
use crate::types::{
    BootstrapSnapshot, ChannelSummary, EnterpriseConnectionState, MobileSpaceKind,
    MobileSpaceSession, SignInRequest, SpaceModelPolicy, WebProvidersPolicy,
};

const AUTH_TIMEOUT: Duration = Duration::from_secs(20);
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(25);

/// Authenticate via `POST /api/v0/auth/login`, persist the encrypted session under its
/// canonical `SpacePartitionKey`, and activate the partition.
pub async fn sign_in(
    http: &MobileHttpClient,
    storage: &StorageManager,
    req: &SignInRequest,
) -> Result<MobileSpaceSession, MobileError> {
    let body = json!({
        "username": req.username.trim(),
        "password": req.password,
    });
    let (_status, val) = http
        .request_public_json(
            &req.server_url,
            req.space_kind,
            Method::POST,
            "/api/v0/auth/login",
            Some(&body),
            AUTH_TIMEOUT,
        )
        .await?;

    let token = val
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            MobileError::validation(
                "missing_session_token",
                "登录响应缺少会话令牌。",
                "Login response did not contain a session token",
            )
        })?
        .to_owned();

    let user = val.get("user").cloned().unwrap_or(serde_json::Value::Null);
    let user_id = user
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(req.username.trim())
        .to_owned();
    let username = user
        .get("username")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or_else(|| Some(req.username.trim().to_owned()));
    let display_name = user
        .get("displayName")
        .and_then(|v| v.as_str())
        .map(str::to_owned);

    let mut enterprise_id = req
        .enterprise_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| extract_json_str(&val, &["enterpriseId"]))
        .or_else(|| extract_json_str(&val, &["space", "enterpriseId"]))
        .or_else(|| extract_json_str(&val, &["spaceContext", "enterpriseId"]))
        .or_else(|| extract_json_str(&user, &["enterpriseId"]));
    let mut enterprise_name = req
        .enterprise_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| extract_json_str(&val, &["enterpriseName"]))
        .or_else(|| extract_json_str(&val, &["space", "enterpriseName"]))
        .or_else(|| extract_json_str(&val, &["spaceContext", "enterpriseName"]));

    if req.space_kind == MobileSpaceKind::Enterprise && enterprise_id.is_none() {
        if let Ok((_cfg_status, cfg_val)) = http
            .request_public_json(
                &req.server_url,
                req.space_kind,
                Method::GET,
                "/api/v0/auth/config",
                None,
                Duration::from_secs(10),
            )
            .await
        {
            enterprise_id = extract_json_str(&cfg_val, &["enterpriseId"])
                .or_else(|| extract_json_str(&cfg_val, &["space", "enterpriseId"]));
            if enterprise_name.is_none() {
                enterprise_name = extract_json_str(&cfg_val, &["enterpriseName"])
                    .or_else(|| extract_json_str(&cfg_val, &["space", "enterpriseName"]));
            }
        }
    }

    let pk = compute_space_partition_key(
        req.space_kind,
        &req.server_url,
        enterprise_id.as_deref(),
        Some(&user_id),
    )?;

    let model_policy = match req.space_kind {
        MobileSpaceKind::Personal => SpaceModelPolicy::personal(),
        MobileSpaceKind::Enterprise => SpaceModelPolicy::enterprise(WebProvidersPolicy::ReadOnly),
    };
    let session = MobileSpaceSession {
        space_partition_key: pk.sha256,
        server_url: req.server_url.trim().trim_end_matches('/').to_owned(),
        space_kind: req.space_kind,
        user_id,
        username,
        display_name,
        enterprise_id,
        enterprise_name,
        connection_state: EnterpriseConnectionState::EnterpriseOnline,
        model_policy,
        has_token: true,
    };

    storage.save_session(&session, Some(&token), true)?;
    Ok(session)
}

/// Fetch `GET /api/v0/client-bootstrap` (which also serves as session verification; `401`
/// immediately signals `AuthRequired`), persist the baseline channels and event cursor,
/// and return a structured [`BootstrapSnapshot`].
pub async fn fetch_bootstrap(
    http: &MobileHttpClient,
    storage: &StorageManager,
    session: &MobileSpaceSession,
) -> Result<BootstrapSnapshot, MobileError> {
    let token = storage.load_session_token(&session.space_partition_key)?;
    let (_status, val) = http
        .request_json(
            session,
            token.as_deref(),
            Method::GET,
            "/api/v0/client-bootstrap",
            None,
            BOOTSTRAP_TIMEOUT,
        )
        .await?;

    let cursor = parse_cursor_field(&val);
    let user_id = val
        .get("workspace")
        .and_then(|w| w.get("userId"))
        .and_then(|v| v.as_str())
        .unwrap_or(&session.user_id)
        .to_owned();
    let username = val
        .get("workspace")
        .and_then(|w| w.get("username"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or_else(|| session.username.clone());

    let space_ctx = val.get("spaceContext");
    let space_kind = space_ctx
        .and_then(|s| s.get("spaceKind").or_else(|| s.get("spaceType")))
        .and_then(|v| v.as_str())
        .and_then(MobileSpaceKind::from_wire)
        .unwrap_or(session.space_kind);
    if space_kind != session.space_kind {
        return Err(MobileError::enterprise_fail_closed(
            "space_kind_mismatch",
            Some(409),
            false,
            "服务端空间类型与当前登录空间不匹配。",
            "Server space kind does not match the active session space kind.",
        ));
    }

    let policy_state_raw = space_ctx
        .and_then(|s| s.get("policyState"))
        .and_then(|v| v.as_str())
        .unwrap_or("active");
    let policy_state = match policy_state_raw.trim().to_ascii_lowercase().as_str() {
        "paused_unverified" => botseat_core::enums::SpacePolicyState::PausedUnverified,
        "revoked" => botseat_core::enums::SpacePolicyState::Revoked,
        "restricted_expired" => botseat_core::enums::SpacePolicyState::RestrictedExpired,
        "exiting" => botseat_core::enums::SpacePolicyState::Exiting,
        _ => botseat_core::enums::SpacePolicyState::Active,
    };

    if session.space_kind == MobileSpaceKind::Enterprise {
        let mut guard = crate::space_guard::EnterpriseFailClosedGuard::from_session(session);
        let apply_res = guard.apply_hub_status(true, policy_state);
        let mut updated = session.clone();
        updated.connection_state = guard.state();
        let _ = storage
            .open_meta()
            .and_then(|m| m.upsert_saved_space(&updated));
        apply_res?;
    }

    let enterprise_id = space_ctx
        .and_then(|s| s.get("enterpriseId"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or_else(|| session.enterprise_id.clone());
    let enterprise_name = space_ctx
        .and_then(|s| s.get("enterpriseName"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or_else(|| session.enterprise_name.clone());

    let bots_arr = val
        .get("bots")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let channels_arr = val
        .get("channels")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let part = storage.open_partition(&session.space_partition_key)?;
    let mut channels = Vec::with_capacity(channels_arr.len());
    for ch in &channels_arr {
        if let Some(id) = ch.get("id").and_then(|v| v.as_str()) {
            let _ = part.upsert_channel_projection(id, ch);
            channels.push(ChannelSummary {
                id: id.to_owned(),
                name: ch
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned(),
                kind: ch
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("bot_dm")
                    .to_owned(),
            });
        }
    }
    part.set_cursor("events", cursor)?;

    Ok(BootstrapSnapshot {
        space_partition_key: session.space_partition_key.clone(),
        cursor,
        user_id,
        username,
        space_kind,
        enterprise_id,
        enterprise_name,
        bot_count: bots_arr.len() as u32,
        channel_count: channels.len() as u32,
        channels,
        raw_json: val.to_string(),
    })
}

/// Sign out of a space partition, optionally wiping all local encrypted data for that partition.
pub async fn sign_out(
    http: &MobileHttpClient,
    storage: &StorageManager,
    partition_key: &str,
    wipe_local: bool,
) -> Result<(), MobileError> {
    if let Ok(Some(session)) = storage.open_meta()?.get_saved_space(partition_key) {
        let token = storage.load_session_token(partition_key).ok().flatten();
        let _ = http
            .request_json(
                &session,
                token.as_deref(),
                Method::POST,
                "/api/v0/auth/sign-out",
                None,
                Duration::from_secs(10),
            )
            .await;

        if wipe_local {
            storage.wipe_partition(partition_key)?;
        } else {
            let part = storage.open_partition(partition_key)?;
            part.delete_secure_kv("session_token")?;
            let mut expired = session;
            expired.has_token = false;
            expired.connection_state = EnterpriseConnectionState::SignedOut;
            storage.open_meta()?.upsert_saved_space(&expired)?;
        }
    }
    Ok(())
}

fn extract_json_str(root: &serde_json::Value, path: &[&str]) -> Option<String> {
    let mut cur = root;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_cursor_field(val: &serde_json::Value) -> i64 {
    match val.get("cursor") {
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}
