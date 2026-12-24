//! Group realtime voice relay coordination, addressed-turn fallback (`fallback:<runId>`),
//! next-round `@mention` lookahead creation, and `voice-digest-silent` job handling
//! (`Spec 009`, Task 3.1 / `FP-069` + `FP-070`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::enums::JobQueueName;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::EnqueueJob;
use botseat_core::voice::{VoiceParticipant, is_addressed_turn, resolve_relay_responders};
use botseat_db::{DbError, JobQueueRepo, Spec005ChatRepo, Spec005GroupRepo};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub const GROUP_VOICE_MAX_ROUNDS: i32 = 6;
pub const GROUP_VOICE_MAX_MEMBER_TURNS: usize = 12;

/// Callback notified whenever a group voice delivery settles (`on_group_delivery_settled`).
#[async_trait]
pub trait GroupVoiceSettlementNotifier: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    async fn on_group_delivery_settled(
        &self,
        session_id: Uuid,
        turn_id: &str,
        run_id: Uuid,
        call_id: &str,
        persisted_message_id: Uuid,
        speaker_bot_id: Uuid,
        full_text: &str,
    );

    #[allow(clippy::too_many_arguments)]
    async fn on_group_delivery_settled_with_voice(
        &self,
        session_id: Uuid,
        turn_id: &str,
        run_id: Uuid,
        call_id: &str,
        persisted_message_id: Uuid,
        speaker_bot_id: Uuid,
        full_text: &str,
        _voice: Option<&str>,
    ) {
        self.on_group_delivery_settled(
            session_id,
            turn_id,
            run_id,
            call_id,
            persisted_message_id,
            speaker_bot_id,
            full_text,
        )
        .await;
    }
}

/// Callback notified whenever a single-chat voice user turn finishes with an assistant reply (`P0-3`).
#[async_trait]
pub trait VoiceReplyReadyNotifier: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    async fn on_reply_ready(
        &self,
        session_id: Option<Uuid>,
        channel_id: Uuid,
        bot_id: Uuid,
        turn_id: Option<&str>,
        message_id: &str,
        full_text: &str,
    );

    #[allow(clippy::too_many_arguments)]
    async fn on_reply_ready_with_run(
        &self,
        session_id: Option<Uuid>,
        channel_id: Uuid,
        bot_id: Uuid,
        turn_id: Option<&str>,
        _run_id: Option<Uuid>,
        message_id: &str,
        full_text: &str,
    ) {
        self.on_reply_ready(
            session_id, channel_id, bot_id, turn_id, message_id, full_text,
        )
        .await;
    }
}

/// Production HTTP notifier calling Server `POST /api/internal/voice/group-delivery-settled` (`P0-5`).
#[derive(Clone)]
pub struct HttpGroupVoiceSettlementNotifier {
    server_base_url: String,
    control_token: Option<String>,
    http: reqwest::Client,
}

impl HttpGroupVoiceSettlementNotifier {
    pub fn new(server_base_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .expect("build HttpGroupVoiceSettlementNotifier client");
        Self {
            server_base_url: server_base_url.trim_end_matches('/').to_owned(),
            control_token,
            http,
        }
    }
}

#[async_trait]
impl GroupVoiceSettlementNotifier for HttpGroupVoiceSettlementNotifier {
    async fn on_group_delivery_settled(
        &self,
        session_id: Uuid,
        turn_id: &str,
        run_id: Uuid,
        call_id: &str,
        persisted_message_id: Uuid,
        speaker_bot_id: Uuid,
        full_text: &str,
    ) {
        self.on_group_delivery_settled_with_voice(
            session_id,
            turn_id,
            run_id,
            call_id,
            persisted_message_id,
            speaker_bot_id,
            full_text,
            None,
        )
        .await;
    }

    async fn on_group_delivery_settled_with_voice(
        &self,
        session_id: Uuid,
        turn_id: &str,
        run_id: Uuid,
        call_id: &str,
        persisted_message_id: Uuid,
        speaker_bot_id: Uuid,
        full_text: &str,
        voice: Option<&str>,
    ) {
        let url = format!(
            "{}/api/internal/voice/group-delivery-settled",
            self.server_base_url
        );
        let mut req = self.http.post(&url).json(&json!({
            "sessionId": session_id,
            "turnId": turn_id,
            "runId": run_id.to_string(),
            "callId": call_id,
            "messageId": persisted_message_id.to_string(),
            "speakerBotId": speaker_bot_id,
            "fullText": full_text,
            "voice": voice,
        }));
        if let Some(tok) = self.control_token.as_deref() {
            req = req.bearer_auth(tok);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => {
                tracing::warn!(
                    session_id = %session_id,
                    status = resp.status().as_u16(),
                    "Server /api/internal/voice/group-delivery-settled returned non-2xx"
                );
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %session_id,
                    error = %err,
                    "Failed posting group-delivery-settled callback to server"
                );
            }
        }
    }
}

/// Production HTTP notifier calling Server `POST /api/internal/voice/reply-ready` (`P0-3`).
#[derive(Clone)]
pub struct HttpVoiceReplyReadyNotifier {
    server_base_url: String,
    control_token: Option<String>,
    http: reqwest::Client,
}

impl HttpVoiceReplyReadyNotifier {
    pub fn new(server_base_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .expect("build HttpVoiceReplyReadyNotifier client");
        Self {
            server_base_url: server_base_url.trim_end_matches('/').to_owned(),
            control_token,
            http,
        }
    }
}

#[async_trait]
impl VoiceReplyReadyNotifier for HttpVoiceReplyReadyNotifier {
    async fn on_reply_ready(
        &self,
        session_id: Option<Uuid>,
        channel_id: Uuid,
        bot_id: Uuid,
        turn_id: Option<&str>,
        message_id: &str,
        full_text: &str,
    ) {
        self.on_reply_ready_with_run(
            session_id, channel_id, bot_id, turn_id, None, message_id, full_text,
        )
        .await;
    }

    async fn on_reply_ready_with_run(
        &self,
        session_id: Option<Uuid>,
        channel_id: Uuid,
        bot_id: Uuid,
        turn_id: Option<&str>,
        run_id: Option<Uuid>,
        message_id: &str,
        full_text: &str,
    ) {
        let url = format!("{}/api/internal/voice/reply-ready", self.server_base_url);
        let mut req = self.http.post(&url).json(&json!({
            "sessionId": session_id,
            "channelId": channel_id,
            "botId": bot_id,
            "turnId": turn_id,
            "runId": run_id.map(|u| u.to_string()),
            "messageId": message_id,
            "text": full_text,
        }));
        if let Some(tok) = self.control_token.as_deref() {
            req = req.bearer_auth(tok);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => {
                tracing::warn!(
                    channel_id = %channel_id,
                    status = resp.status().as_u16(),
                    "Server /api/internal/voice/reply-ready returned non-2xx"
                );
            }
            Err(err) => {
                tracing::warn!(
                    channel_id = %channel_id,
                    error = %err,
                    "Failed posting reply-ready callback to server"
                );
            }
        }
    }
}

/// Metadata resolved from a group round's root message (`metadata.voice`).
#[derive(Debug, Clone)]
pub struct GroupVoiceRoundContext {
    pub round_id: Uuid,
    pub channel_id: Uuid,
    pub root_message_id: Uuid,
    pub round_index: i32,
    pub session_id: Uuid,
    pub turn_id: String,
    pub participants: Vec<VoiceParticipant>,
    pub responder_ids: Vec<Uuid>,
}

/// Check whether `round_id` belongs to a group voice conversation by inspecting its **root**
/// message's `metadata.voice` (so `@mention` relay sub-rounds are also recognized as voice rounds!).
pub async fn resolve_group_voice_round_context(
    pool: &PgPool,
    round_id: Uuid,
) -> Result<Option<GroupVoiceRoundContext>, DbError> {
    let round_row = sqlx::query(
        r#"
        SELECT r.channel_id, r.trigger_message_id, r.root_message_id, r.round_index,
               m.metadata AS root_metadata
        FROM channel_rounds r
        INNER JOIN channel_messages m
            ON m.id = COALESCE(r.root_message_id, r.trigger_message_id)
        WHERE r.id = $1
        "#,
    )
    .bind(round_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = round_row else {
        return Ok(None);
    };
    let root_meta: Value = row.try_get("root_metadata")?;
    let Some(voice_obj) = root_meta.get("voice").and_then(Value::as_object) else {
        return Ok(None);
    };

    let Some(session_id) = voice_obj
        .get("sessionId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(None);
    };
    let turn_id = voice_obj
        .get("turnId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let channel_id: Uuid = row.try_get("channel_id")?;
    let trigger_msg_id: Uuid = row.try_get("trigger_message_id")?;
    let root_message_id: Uuid = row
        .try_get::<Option<Uuid>, _>("root_message_id")?
        .unwrap_or(trigger_msg_id);
    let round_index: i32 = row.try_get("round_index")?;

    // Load active participants from `voice_sessions.participant_bot_ids` joined with `bots`
    let group_repo = Spec005GroupRepo::new(pool.clone());
    let members = group_repo.list_channel_members(channel_id).await?;
    let session_participants: Vec<Uuid> = sqlx::query_scalar::<_, Value>(
        "SELECT participant_bot_ids FROM voice_sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await?
    .and_then(|v| serde_json::from_value::<Vec<Uuid>>(v).ok())
    .unwrap_or_default();

    let participants: Vec<VoiceParticipant> = members
        .into_iter()
        .filter(|m| session_participants.is_empty() || session_participants.contains(&m.bot_id))
        .map(|m| VoiceParticipant {
            bot_id: m.bot_id,
            name: m.name,
            ordinal: m.ordinal,
        })
        .collect();

    let deliv_rows = sqlx::query(
        "SELECT bot_id FROM channel_deliveries WHERE round_id = $1 ORDER BY ordinal ASC",
    )
    .bind(round_id)
    .fetch_all(pool)
    .await?;
    let responder_ids: Vec<Uuid> = deliv_rows
        .into_iter()
        .filter_map(|r| r.try_get::<Uuid, _>("bot_id").ok())
        .collect();

    Ok(Some(GroupVoiceRoundContext {
        round_id,
        channel_id,
        root_message_id,
        round_index,
        session_id,
        turn_id,
        participants,
        responder_ids,
    }))
}

/// Build the spoken-style & handoff prompt addendum injected into group voice turns (`FP-069`).
pub fn build_group_voice_prompt_hint(ctx: &GroupVoiceRoundContext, current_bot_id: Uuid) -> Value {
    let other_names: Vec<String> = ctx
        .participants
        .iter()
        .filter(|p| p.bot_id != current_bot_id)
        .map(|p| format!("@{}", p.name))
        .collect();
    let handoff = if other_names.is_empty() {
        "Respond concisely in natural spoken language.".to_owned()
    } else {
        format!(
            "Respond concisely in natural spoken language. If another participant should speak next, hand off explicitly by mentioning them ({}).",
            other_names.join(", ")
        )
    };
    json!({
        "voiceSpeech": true,
        "enableSlowToolNarration": false,
        "voiceSessionId": ctx.session_id,
        "voiceTurnId": ctx.turn_id,
        "voicePromptHint": handoff,
    })
}

/// Addressed-turn fallback (`stage_addressed_fallback`, `FP-069`):
/// When an addressed bot completes normally without calling `SendToUser`, persist its final
/// non-empty `agent_message` using `callId = fallback:<runId>` so the voice room never goes silent.
pub async fn stage_addressed_fallback(
    pool: &PgPool,
    ctx: &GroupVoiceRoundContext,
    bot_id: Uuid,
    run_id: Uuid,
    explicitly_addressed: bool,
    send_to_user_called: bool,
    last_agent_message: Option<&str>,
) -> Result<Option<(Uuid, String, String)>, DbError> {
    if send_to_user_called {
        return Ok(None);
    }
    if !is_addressed_turn(&ctx.responder_ids, bot_id, explicitly_addressed) {
        return Ok(None);
    }
    let Some(text) = last_agent_message
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "(pass)")
    else {
        return Ok(None);
    };

    let call_id = format!("fallback:{run_id}");
    let chat_repo = Spec005ChatRepo::new(pool.clone());
    let (msg, _dup) = chat_repo
        .append_agent_message(
            ctx.channel_id,
            Some(bot_id),
            Some(run_id),
            text,
            Some(&call_id),
            json!({
                "voice": {
                    "sessionId": ctx.session_id,
                    "turnId": ctx.turn_id,
                    "fallback": true,
                }
            }),
        )
        .await?;

    Ok(Some((msg.id, call_id, text.to_owned())))
}

/// Settle a completed group voice delivery:
/// 1. Stage addressed fallback if the bot omitted `SendToUser`
/// 2. Notify `on_group_delivery_settled` so `VoiceService` plays ONLY `unspoken_remainder`
/// 3. If all deliveries in the round are done and reply `@mentions` another participant (within
///    round & member-turn limits), create the next relay round (`round_index + 1`) in a single
///    transaction so the next bot begins thinking while the previous bot is still speaking!
#[allow(clippy::too_many_arguments)]
pub async fn settle_group_voice_delivery(
    pool: &PgPool,
    ctx: &GroupVoiceRoundContext,
    bot_id: Uuid,
    run_id: Uuid,
    explicitly_addressed: bool,
    send_to_user_called: bool,
    published_message: Option<(Uuid, String, String)>, // (message_id, call_id, full_text)
    last_agent_message: Option<&str>,
    notifier: Option<&Arc<dyn GroupVoiceSettlementNotifier>>,
) -> Result<Option<Uuid>, DbError> {
    let resolved_msg = match published_message {
        Some(m) => Some(m),
        None => {
            stage_addressed_fallback(
                pool,
                ctx,
                bot_id,
                run_id,
                explicitly_addressed,
                send_to_user_called,
                last_agent_message,
            )
            .await?
        }
    };

    let Some((msg_id, call_id, full_text)) = resolved_msg else {
        return Ok(None);
    };

    if let Some(n) = notifier {
        let speaker_voice: Option<String> =
            sqlx::query_scalar::<_, Option<String>>("SELECT voice FROM bots WHERE id = $1")
                .bind(bot_id)
                .fetch_optional(pool)
                .await?
                .flatten()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());
        n.on_group_delivery_settled_with_voice(
            ctx.session_id,
            &ctx.turn_id,
            run_id,
            &call_id,
            msg_id,
            bot_id,
            &full_text,
            speaker_voice.as_deref(),
        )
        .await;
    }

    // Check if this was the last pending delivery in the round
    let remaining_pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_deliveries WHERE round_id = $1 AND status IN ('pending', 'queued', 'processing')",
    )
    .bind(ctx.round_id)
    .fetch_one(pool)
    .await?;
    if remaining_pending > 0 {
        return Ok(None);
    }

    // Check round and member-turn limits
    if ctx.round_index + 1 >= GROUP_VOICE_MAX_ROUNDS {
        return Ok(None);
    }
    let total_member_turns: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)::bigint
        FROM channel_deliveries d
        INNER JOIN channel_rounds r ON r.id = d.round_id
        WHERE r.root_message_id = $1
        "#,
    )
    .bind(ctx.root_message_id)
    .fetch_one(pool)
    .await?;
    if (total_member_turns as usize) >= GROUP_VOICE_MAX_MEMBER_TURNS {
        return Ok(None);
    }

    let next_responders = resolve_relay_responders(&full_text, bot_id, &ctx.participants);
    if next_responders.is_empty() {
        return Ok(None);
    }

    // Atomically create next relay round (`round_index + 1`) + enqueue `BotWake` in one transaction
    let mut tx = pool.begin().await?;
    let next_round_id = new_uuid_v7();
    let next_round_index = ctx.round_index + 1;
    sqlx::query(
        r#"
        INSERT INTO channel_rounds (
            id, channel_id, trigger_message_id, root_message_id,
            round_index, member_turn_offset, initiator_bot_id,
            status, current_ordinal, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, 'queued', 0, now(), now())
        "#,
    )
    .bind(next_round_id)
    .bind(ctx.channel_id)
    .bind(msg_id)
    .bind(ctx.root_message_id)
    .bind(next_round_index)
    .bind(total_member_turns as i32)
    .bind(bot_id)
    .execute(&mut *tx)
    .await?;

    for (ord, &next_bot) in next_responders.iter().enumerate() {
        sqlx::query(
            r#"
            INSERT INTO channel_deliveries (
                id, round_id, bot_id, ordinal, status, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, 'pending', now(), now())
            "#,
        )
        .bind(new_uuid_v7())
        .bind(next_round_id)
        .bind(next_bot)
        .bind(ord as i32)
        .execute(&mut *tx)
        .await?;
    }

    let mut job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "channel_round",
            "channelId": ctx.channel_id,
            "roundId": next_round_id,
            "voiceSessionId": ctx.session_id,
            "voiceTurnId": ctx.turn_id,
        }),
    );
    job.dedupe_key = Some(format!("voice-relay-round:{next_round_id}"));
    job.priority = 10;
    JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;
    tx.commit().await?;

    Ok(Some(next_round_id))
}
