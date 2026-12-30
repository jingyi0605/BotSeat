//! Single-snapshot `GET /api/v0/client-bootstrap` (`REPEATABLE READ READ ONLY`) with
//! single-flight coalescing and `Server-Timing`, plus `GET /api/v0/client-runtime`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use tokio::sync::{Mutex, broadcast};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::ApiResult;
use crate::notifications::presence::compute_notification_routing_in_tx;
use crate::state::AppState;

const BOOTSTRAP_FOLLOWER_TIMEOUT: Duration = Duration::from_secs(15);

type BootstrapFlightResult = Result<Arc<Value>, String>;
type BootstrapFlightMap = HashMap<String, broadcast::Sender<BootstrapFlightResult>>;

/// Per-user single-flight coalescer for `/api/v0/client-bootstrap`.
/// Executes the leader snapshot inside an independent `tokio::spawn` task so client disconnect
/// or request cancellation on the leader can NEVER leave a wedged entry in the map.
#[derive(Default)]
pub struct BootstrapSingleFlight {
    inflight: Arc<Mutex<BootstrapFlightMap>>,
}

impl BootstrapSingleFlight {
    pub fn new() -> Self {
        Self::default()
    }

    /// Execute `work` under single-flight deduplication for `key`.
    /// Leader work runs in a detached task with a guaranteed cleanup guard, and followers wait
    /// with a bounded timeout (`BOOTSTRAP_FOLLOWER_TIMEOUT`).
    pub async fn run_coalesced<F, Fut>(&self, key: String, work: F) -> Result<Arc<Value>, String>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Value, String>> + Send + 'static,
    {
        let mut rx = {
            let mut map = self.inflight.lock().await;
            if let Some(tx) = map.get(&key) {
                tx.subscribe()
            } else {
                let (tx, rx) = broadcast::channel(8);
                map.insert(key.clone(), tx.clone());
                let map_ref = Arc::clone(&self.inflight);
                let key_owned = key.clone();
                tokio::spawn(async move {
                    let result = work().await.map(Arc::new);
                    let sender = {
                        let mut guard = map_ref.lock().await;
                        guard.remove(&key_owned)
                    };
                    if let Some(s) = sender {
                        let _ = s.send(result);
                    }
                });
                rx
            }
        };

        match tokio::time::timeout(BOOTSTRAP_FOLLOWER_TIMEOUT, rx.recv()).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("bootstrap single-flight sender dropped".to_owned()),
            Err(_) => Err("bootstrap single-flight timed out".to_owned()),
        }
    }
}

/// `GET /api/v0/client-bootstrap` — executes all queries inside a single
/// `REPEATABLE READ READ ONLY` transaction so `cursor` and every entity snapshot reflect
/// the exact same commit high-water mark (zero missed-event race window).
pub async fn get_client_bootstrap(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    let started = Instant::now();
    let flight_key = format!("{}:{}", auth.space_type.as_str(), auth.user_id);

    let state_for_task = state.clone();
    let auth_for_task = auth.clone();
    let coalesced = state
        .bootstrap_flight
        .run_coalesced(flight_key, move || async move {
            build_bootstrap_snapshot(&state_for_task, &auth_for_task)
                .await
                .map_err(|e| format!("{e:?}"))
        })
        .await;

    let payload = match coalesced {
        Ok(val) => (*val).clone(),
        Err(_) => build_bootstrap_snapshot(&state, &auth).await?,
    };

    let dur_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut resp = (StatusCode::OK, Json(payload)).into_response();
    if let Ok(val) = HeaderValue::from_str(&format!("bootstrap;dur={dur_ms:.2}")) {
        resp.headers_mut()
            .insert(HeaderName::from_static("server-timing"), val);
    }
    Ok(resp)
}

async fn build_bootstrap_snapshot(state: &AppState, auth: &AuthContext) -> ApiResult<Value> {
    let mut tx: Transaction<'_, Postgres> = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    // 1. High-water mark event sequence within the EXACT same snapshot
    let cursor: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM events")
        .fetch_one(&mut *tx)
        .await?;

    // 2. Notification routing from notification_presences & notification_preferences
    let notification_routing =
        compute_notification_routing_in_tx(&mut tx, &auth.user_id, Utc::now()).await?;

    // 3. Visible bots (enterprise strictly scoped to owner + active lifecycle)
    let bot_rows = if state.config.is_enterprise() {
        sqlx::query(
            r#"
            SELECT b.id, b.name, b.title, b.description, b.instructions, b.voice, b.is_primary,
                   b.status, b.space_type, b.enterprise_lifecycle, b.ownership_epoch, b.icon,
                   b.color, b.environment_mode, b.target_computer_id, b.inference_config, b.notify_level,
                   b.preferences, b.updated_at,
                   (
                       SELECT c.id
                       FROM channels c
                       INNER JOIN channel_members cm ON cm.channel_id = c.id
                       WHERE c.kind = 'bot_dm'
                         AND c.archived_at IS NULL
                         AND cm.bot_id = b.id
                       ORDER BY c.created_at ASC
                       LIMIT 1
                   ) AS dm_channel_id
            FROM bots b
            WHERE b.archived_at IS NULL
              AND b.status <> 'archived'
              AND COALESCE((b.preferences->>'hidden_from_sidebar')::boolean, false) = false
              AND b.owner_user_id = $1
              AND b.enterprise_lifecycle = 'active'
            ORDER BY b.is_primary DESC, b.created_at ASC, b.id ASC
            "#,
        )
        .bind(&auth.user_id)
        .fetch_all(&mut *tx)
        .await?
    } else {
        sqlx::query(
            r#"
            SELECT b.id, b.name, b.title, b.description, b.instructions, b.voice, b.is_primary,
                   b.status, b.space_type, b.enterprise_lifecycle, b.ownership_epoch, b.icon,
                   b.color, b.environment_mode, b.target_computer_id, b.inference_config, b.notify_level,
                   b.preferences, b.updated_at,
                   (
                       SELECT c.id
                       FROM channels c
                       INNER JOIN channel_members cm ON cm.channel_id = c.id
                       WHERE c.kind = 'bot_dm'
                         AND c.archived_at IS NULL
                         AND cm.bot_id = b.id
                       ORDER BY c.created_at ASC
                       LIMIT 1
                   ) AS dm_channel_id
            FROM bots b
            WHERE b.archived_at IS NULL
              AND b.status <> 'archived'
              AND COALESCE((b.preferences->>'hidden_from_sidebar')::boolean, false) = false
            ORDER BY b.is_primary DESC, b.created_at ASC, b.id ASC
            "#,
        )
        .fetch_all(&mut *tx)
        .await?
    };

    let is_enterprise = state.config.is_enterprise();
    let inference_ctx = if is_enterprise {
        None
    } else {
        Some(crate::spec005::bots::PersonalInferenceContext::load(&state.pool).await)
    };
    let bots: Vec<Value> = bot_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let bot_id = r.try_get::<Uuid, _>("id")?;
            let prefs = r.try_get::<Value, _>("preferences")?;
            let avatar_url = botseat_core::bot::bot_avatar_url_from_preferences(bot_id, &prefs);
            let notify_level = r.try_get::<String, _>("notify_level")?;
            let image_generation_enabled = prefs
                .get("imageGenerationEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let inference_config = r.try_get::<Option<Value>, _>("inference_config")?;
            let target_computer_id = r.try_get::<Option<Uuid>, _>("target_computer_id")?;
            let mut item = json!({
                "id": bot_id,
                "dmChannelId": r.try_get::<Option<Uuid>, _>("dm_channel_id")?,
                "name": r.try_get::<String, _>("name")?,
                "title": r.try_get::<Option<String>, _>("title")?,
                "description": r.try_get::<Option<String>, _>("description")?,
                "instructions": r.try_get::<String, _>("instructions")?,
                "voice": if is_enterprise { None } else { r.try_get::<Option<String>, _>("voice")? },
                "isPrimary": r.try_get::<bool, _>("is_primary")?,
                "status": r.try_get::<String, _>("status")?,
                "spaceType": r.try_get::<String, _>("space_type")?,
                "enterpriseLifecycle": r.try_get::<String, _>("enterprise_lifecycle")?,
                "ownershipEpoch": r.try_get::<i32, _>("ownership_epoch")?,
                "icon": r.try_get::<Option<String>, _>("icon")?,
                "color": r.try_get::<Option<String>, _>("color")?,
                "hasAvatar": avatar_url.is_some(),
                "avatarUrl": avatar_url,
                "environmentMode": r.try_get::<String, _>("environment_mode")?,
                "targetComputerId": target_computer_id,
                "assignedComputerId": target_computer_id,
                "imageGenerationEnabled": image_generation_enabled,
                "notificationsEnabled": notify_level != "off",
                "notifyLevel": notify_level,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            });
            if !is_enterprise {
                let model = crate::spec005::bots::extract_bot_model_selection(
                    inference_config.as_ref(),
                );
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("model".to_owned(), model.clone());
                    if let Some(ref ctx) = inference_ctx {
                        ctx.apply_to_bot_object(obj, &model);
                    }
                }
            }
            botseat_core::model_governance::WorkspaceModelGuard::sanitize_bot_view_for_space(
                &mut item,
                is_enterprise,
            );
            Ok(item)
        })
        .collect::<Result<_, _>>()?;

    // 4. Visible channels (exclude internal agent_dm & Spec 023 bot_side_chat channels)
    let channel_rows = sqlx::query(
        r#"
        SELECT id, kind, name, description, avatar_path, group_mode, notifications_muted,
               hidden_from_sidebar, metadata, updated_at
        FROM channels
        WHERE archived_at IS NULL
          AND kind NOT IN ('agent_dm', 'bot_side_chat')
        ORDER BY updated_at DESC
        LIMIT 200
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;

    let channels: Vec<Value> = channel_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let channel_id = r.try_get::<Uuid, _>("id")?;
            let avatar_path = r.try_get::<Option<String>, _>("avatar_path")?;
            let has_avatar = avatar_path.as_deref().is_some_and(|s| !s.trim().is_empty());
            let avatar_url = avatar_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| {
                    let ver: String = p
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .take(12)
                        .collect();
                    if ver.is_empty() {
                        format!("/api/v0/channels/{channel_id}/avatar")
                    } else {
                        format!("/api/v0/channels/{channel_id}/avatar?v={ver}")
                    }
                });
            let metadata = r.try_get::<Value, _>("metadata")?;
            let coordinator_bot_id = metadata
                .get("coordinatorBotId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let wake_policy = metadata
                .get("wakePolicy")
                .and_then(Value::as_str)
                .unwrap_or("chief_first")
                .to_owned();
            Ok(json!({
                "id": channel_id,
                "kind": r.try_get::<String, _>("kind")?,
                "name": r.try_get::<Option<String>, _>("name")?,
                "description": r.try_get::<Option<String>, _>("description")?,
                "hasAvatar": has_avatar,
                "avatarUrl": avatar_url,
                "groupMode": r.try_get::<String, _>("group_mode")?,
                "coordinatorBotId": coordinator_bot_id,
                "wakePolicy": wake_policy,
                "notificationsMuted": r.try_get::<bool, _>("notifications_muted")?,
                "hiddenFromSidebar": r.try_get::<bool, _>("hidden_from_sidebar")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    // 5. Latest message per visible channel (exclude agent_dm, bot_side_chat, and task_anchor rows)
    let msg_rows = sqlx::query(
        r#"
        SELECT DISTINCT ON (m.channel_id)
               m.id, m.sequence, m.channel_id, m.sender_kind, m.sender_bot_id, m.message_status, m.content, m.created_at
        FROM channel_messages m
        INNER JOIN channels c ON c.id = m.channel_id
        WHERE c.archived_at IS NULL
          AND c.kind NOT IN ('agent_dm', 'bot_side_chat')
          AND COALESCE(m.metadata->>'kind', '') <> 'task_anchor'
        ORDER BY m.channel_id, m.sequence DESC
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;

    let latest_messages: Vec<Value> = msg_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "sequence": r.try_get::<i64, _>("sequence")?.to_string(),
                "channelId": r.try_get::<Uuid, _>("channel_id")?,
                "senderKind": r.try_get::<String, _>("sender_kind")?,
                "senderBotId": r.try_get::<Option<Uuid>, _>("sender_bot_id")?,
                "status": r.try_get::<String, _>("message_status")?,
                "content": r.try_get::<String, _>("content")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    // 6. Active runs
    let run_rows = sqlx::query(
        r#"
        SELECT id, bot_id, channel_id, origin, status, background_work_pending, started_at, created_at
        FROM runs
        WHERE status IN ('queued', 'running')
        ORDER BY created_at ASC
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;

    let active_runs: Vec<Value> = run_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "botId": r.try_get::<Uuid, _>("bot_id")?,
                "channelId": r.try_get::<Option<Uuid>, _>("channel_id")?,
                "origin": r.try_get::<String, _>("origin")?,
                "status": r.try_get::<String, _>("status")?,
                "backgroundWorkPending": r.try_get::<bool, _>("background_work_pending")?,
                "startedAt": r.try_get::<Option<DateTime<Utc>>, _>("started_at")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    // 7. Active channel rounds
    let round_rows = sqlx::query(
        r#"
        SELECT id, channel_id, trigger_message_id, root_message_id, round_index, status, current_ordinal, created_at
        FROM channel_rounds
        WHERE status IN ('queued', 'running')
        ORDER BY created_at ASC
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;

    let channel_rounds: Vec<Value> = round_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "channelId": r.try_get::<Uuid, _>("channel_id")?,
                "triggerMessageId": r.try_get::<Uuid, _>("trigger_message_id")?,
                "rootMessageId": r.try_get::<Option<Uuid>, _>("root_message_id")?,
                "roundIndex": r.try_get::<i32, _>("round_index")?,
                "status": r.try_get::<String, _>("status")?,
                "currentOrdinal": r.try_get::<i32, _>("current_ordinal")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    // 8. Active subagents
    let subagent_rows = sqlx::query(
        r#"
        SELECT id, parent_bot_id, parent_run_id, parent_channel_id, current_run_id, subagent_type, status, description, created_at
        FROM subagents
        WHERE status IN ('queued', 'running', 'waiting')
        ORDER BY created_at ASC
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;

    let subagents: Vec<Value> = subagent_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "parentBotId": r.try_get::<Uuid, _>("parent_bot_id")?,
                "parentRunId": r.try_get::<Uuid, _>("parent_run_id")?,
                "parentChannelId": r.try_get::<Option<Uuid>, _>("parent_channel_id")?,
                "currentRunId": r.try_get::<Option<Uuid>, _>("current_run_id")?,
                "subagentType": r.try_get::<String, _>("subagent_type")?,
                "status": r.try_get::<String, _>("status")?,
                "description": r.try_get::<Option<String>, _>("description")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    tx.commit().await?;

    let channel = state.current_update_channel().await;
    let health = state
        .health
        .probe(&state.pool, &state.config, &state.computer, &channel)
        .await;

    let profile = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        "SELECT display_name, avatar_sha256 FROM users WHERE id = $1",
    )
    .bind(&auth.user_id)
    .fetch_optional(&state.pool)
    .await?;
    let (profile_display_name, profile_avatar_sha) = profile.unwrap_or((None, None));
    let profile_avatar_url = profile_avatar_sha.map(|sha| {
        format!(
            "/api/v0/profile/avatar?v={}",
            sha.chars().take(12).collect::<String>()
        )
    });

    Ok(json!({
        "cursor": cursor.to_string(),
        "notificationRouting": notification_routing,
        "workspace": {
            "userId": auth.user_id,
            "username": auth.username,
            "displayName": profile_display_name.filter(|n| !n.trim().is_empty()),
            "avatarUrl": profile_avatar_url,
            "locationEnabled": state.config.location_enabled,
        },
        "bots": bots,
        "channels": channels,
        "latestMessages": latest_messages,
        "activeRuns": active_runs,
        "channelRounds": channel_rounds,
        "subagents": subagents,
        "runtime": health.runtime,
        "capabilities": {
            "instance": state.config.instance_capabilities(),
            "parallelTasksV1": true,
            "mandatoryClient": if state.config.is_enterprise() {
                let snap = state.enterprise_policy.snapshot();
                botseat_core::enterprise::compute_effective_mandatory_client_capabilities(
                    snap.policy_state,
                    &snap.extra_mandatory_client_capabilities,
                )
            } else {
                Vec::new()
            },
            "modelSettingsHidden": state.config.is_enterprise(),
        },
        "spaceContext": {
            "spaceType": auth.space_type.as_str(),
            "spaceKind": auth.space_type.as_str(),
            "serverKind": state.config.space_env.server_kind.as_str(),
            "enterpriseId": auth.enterprise_id,
            "enterpriseName": state.config.space_env.enterprise_name,
            "instanceId": state.config.instance_id,
            "policyState": auth.policy_state.as_str(),
        },
    }))
}

/// `GET /api/v0/client-runtime` -> `{ runtime }`.
pub async fn get_client_runtime(State(state): State<AppState>) -> Json<Value> {
    let channel = state.current_update_channel().await;
    let health = state
        .health
        .probe(&state.pool, &state.config, &state.computer, &channel)
        .await;
    Json(json!({ "runtime": health.runtime }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn single_flight_leader_cancellation_never_wedges_followers_or_next_requests() {
        let sf = Arc::new(BootstrapSingleFlight::new());
        let runs = Arc::new(AtomicUsize::new(0));

        // Spawn leader and abort its HTTP caller task mid-flight
        let sf_leader = Arc::clone(&sf);
        let runs_leader = Arc::clone(&runs);
        let leader = tokio::spawn(async move {
            let _ = sf_leader
                .run_coalesced("personal:u1".to_owned(), move || async move {
                    runs_leader.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    Ok(json!({ "cursor": "42" }))
                })
                .await;
        });

        // Give leader time to enter the flight map, then subscribe a follower and abort leader
        tokio::time::sleep(Duration::from_millis(15)).await;
        let sf_follower = Arc::clone(&sf);
        let follower = tokio::spawn(async move {
            sf_follower
                .run_coalesced("personal:u1".to_owned(), || async {
                    Ok(json!({ "cursor": "fallback" }))
                })
                .await
        });
        leader.abort();

        let follower_val = tokio::time::timeout(Duration::from_secs(2), follower)
            .await
            .expect("follower must not hang after leader abort")
            .unwrap()
            .expect("follower must receive leader snapshot");
        assert_eq!(follower_val["cursor"], "42");
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        // Subsequent call after completion must NOT be wedged and executes fresh work
        let next = tokio::time::timeout(
            Duration::from_secs(2),
            sf.run_coalesced("personal:u1".to_owned(), || async {
                Ok(json!({ "cursor": "43" }))
            }),
        )
        .await
        .expect("subsequent call must not hang")
        .unwrap();
        assert_eq!(next["cursor"], "43");
    }
}
