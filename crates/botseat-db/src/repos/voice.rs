//! PostgreSQL 17 repository for `72 voice_sessions`, `73 voice_turns`, and
//! `03 system_settings(namespace = 'voice')` (`Spec 009`, `FP-067` .. `FP-070`).
//!
//! Strictly adheres to the 83-table single source of truth in `0001_init.sql`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::enums::{SettingsNamespace, VoiceSessionStatus};
use botseat_core::models::{VoiceSession, VoiceTurn};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::crypto::{decrypt_secret, encrypt_secret};
use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct VoiceRepo {
    pool: PgPool,
}

impl VoiceRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    // ------------------------------------------------------------------------
    // `72 voice_sessions`
    // ------------------------------------------------------------------------

    pub async fn create_session(&self, session: &VoiceSession) -> Result<VoiceSession, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO voice_sessions (
                id, owner_user_id, channel_id, bot_id, participant_bot_ids,
                mode, provider_id, provider_metadata, status,
                started_at, ended_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            RETURNING id, owner_user_id, channel_id, bot_id, participant_bot_ids,
                      mode, provider_id, provider_metadata, status,
                      started_at, ended_at, created_at, updated_at
            "#,
        )
        .bind(session.id)
        .bind(&session.owner_user_id)
        .bind(session.channel_id)
        .bind(session.bot_id)
        .bind(&session.participant_bot_ids)
        .bind(&session.mode)
        .bind(&session.provider_id)
        .bind(&session.provider_metadata)
        .bind(session.status.as_str())
        .bind(session.started_at)
        .bind(session.ended_at)
        .bind(session.created_at)
        .bind(session.updated_at)
        .fetch_one(&self.pool)
        .await?;
        row_to_voice_session(&row)
    }

    pub async fn get_session(&self, session_id: Uuid) -> Result<Option<VoiceSession>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, channel_id, bot_id, participant_bot_ids,
                   mode, provider_id, provider_metadata, status,
                   started_at, ended_at, created_at, updated_at
            FROM voice_sessions
            WHERE id = $1
            "#,
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| row_to_voice_session(&r)).transpose()
    }

    /// Count active non-expired voice sessions for concurrency enforcement (max 3 per auth session).
    pub async fn count_active_sessions(
        &self,
        owner_user_id: &str,
        owner_session_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<i64, DbError> {
        let count: i64 = if let Some(sid) = owner_session_id {
            sqlx::query_scalar(
                r#"
                SELECT COUNT(*)::bigint
                FROM voice_sessions
                WHERE owner_user_id = $1
                  AND status IN ('created', 'active', 'closing')
                  AND provider_metadata->>'ownerSessionId' = $2
                  AND (
                      provider_metadata->>'expiresAt' IS NULL
                      OR (provider_metadata->>'expiresAt')::timestamptz > $3
                  )
                "#,
            )
            .bind(owner_user_id)
            .bind(sid)
            .bind(now)
            .fetch_one(&self.pool)
            .await?
        } else {
            sqlx::query_scalar(
                r#"
                SELECT COUNT(*)::bigint
                FROM voice_sessions
                WHERE owner_user_id = $1
                  AND status IN ('created', 'active', 'closing')
                  AND (
                      provider_metadata->>'expiresAt' IS NULL
                      OR (provider_metadata->>'expiresAt')::timestamptz > $2
                  )
                "#,
            )
            .bind(owner_user_id)
            .bind(now)
            .fetch_one(&self.pool)
            .await?
        };
        Ok(count)
    }

    pub async fn list_active_sessions(&self) -> Result<Vec<VoiceSession>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, channel_id, bot_id, participant_bot_ids,
                   mode, provider_id, provider_metadata, status,
                   started_at, ended_at, created_at, updated_at
            FROM voice_sessions
            WHERE status IN ('created', 'active', 'closing')
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_voice_session).collect()
    }

    pub async fn update_session_status(
        &self,
        session_id: Uuid,
        status: VoiceSessionStatus,
        close_reason: Option<&str>,
    ) -> Result<Option<VoiceSession>, DbError> {
        let mark_started = status == VoiceSessionStatus::Active;
        let mark_ended = matches!(
            status,
            VoiceSessionStatus::Ended | VoiceSessionStatus::Failed
        );
        let meta_patch = match close_reason {
            Some(reason) => json!({ "closeReason": reason }),
            None => json!({}),
        };

        let row = sqlx::query(
            r#"
            UPDATE voice_sessions
            SET status = $2,
                started_at = CASE WHEN $3 AND started_at IS NULL THEN now() ELSE started_at END,
                ended_at = CASE WHEN $4 AND ended_at IS NULL THEN now() ELSE ended_at END,
                provider_metadata = provider_metadata || $5::jsonb,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, channel_id, bot_id, participant_bot_ids,
                      mode, provider_id, provider_metadata, status,
                      started_at, ended_at, created_at, updated_at
            "#,
        )
        .bind(session_id)
        .bind(status.as_str())
        .bind(mark_started)
        .bind(mark_ended)
        .bind(meta_patch)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| row_to_voice_session(&r)).transpose()
    }

    pub async fn merge_session_metadata(
        &self,
        session_id: Uuid,
        mode: Option<&str>,
        patch: &Value,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE voice_sessions
            SET mode = COALESCE($2, mode),
                provider_metadata = provider_metadata || $3::jsonb,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(session_id)
        .bind(mode)
        .bind(patch)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // `73 voice_turns`
    // ------------------------------------------------------------------------

    pub async fn next_turn_sequence(&self, session_id: Uuid) -> Result<i32, DbError> {
        let next: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM voice_turns WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(next)
    }

    pub async fn create_turn(&self, turn: &VoiceTurn) -> Result<VoiceTurn, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO voice_turns (
                id, session_id, sequence, generation, speaker_bot_id, status,
                transcript_user, transcript_assistant, screen_control_meta,
                started_at, completed_at, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            ON CONFLICT (id) DO UPDATE SET
                status = EXCLUDED.status,
                generation = EXCLUDED.generation,
                speaker_bot_id = COALESCE(EXCLUDED.speaker_bot_id, voice_turns.speaker_bot_id),
                transcript_user = COALESCE(EXCLUDED.transcript_user, voice_turns.transcript_user),
                transcript_assistant = COALESCE(EXCLUDED.transcript_assistant, voice_turns.transcript_assistant),
                screen_control_meta = COALESCE(EXCLUDED.screen_control_meta, voice_turns.screen_control_meta),
                completed_at = COALESCE(EXCLUDED.completed_at, voice_turns.completed_at)
            RETURNING id, session_id, sequence, generation, speaker_bot_id, status,
                      transcript_user, transcript_assistant, screen_control_meta,
                      started_at, completed_at, created_at
            "#,
        )
        .bind(turn.id)
        .bind(turn.session_id)
        .bind(turn.sequence)
        .bind(turn.generation)
        .bind(turn.speaker_bot_id)
        .bind(&turn.status)
        .bind(&turn.transcript_user)
        .bind(&turn.transcript_assistant)
        .bind(&turn.screen_control_meta)
        .bind(turn.started_at)
        .bind(turn.completed_at)
        .bind(turn.created_at)
        .fetch_one(&self.pool)
        .await?;
        row_to_voice_turn(&row)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_turn(
        &self,
        turn_id: Uuid,
        status: &str,
        generation: Option<i64>,
        speaker_bot_id: Option<Uuid>,
        transcript_user: Option<&str>,
        transcript_assistant: Option<&str>,
        screen_control_meta: Option<&Value>,
        mark_completed: bool,
    ) -> Result<Option<VoiceTurn>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE voice_turns
            SET status = $2,
                generation = COALESCE($3, generation),
                speaker_bot_id = COALESCE($4, speaker_bot_id),
                transcript_user = COALESCE($5, transcript_user),
                transcript_assistant = COALESCE($6, transcript_assistant),
                screen_control_meta = CASE
                    WHEN $7::jsonb IS NULL THEN screen_control_meta
                    WHEN screen_control_meta IS NULL THEN $7::jsonb
                    ELSE screen_control_meta || $7::jsonb
                END,
                completed_at = CASE WHEN $8 AND completed_at IS NULL THEN now() ELSE completed_at END
            WHERE id = $1
            RETURNING id, session_id, sequence, generation, speaker_bot_id, status,
                      transcript_user, transcript_assistant, screen_control_meta,
                      started_at, completed_at, created_at
            "#,
        )
        .bind(turn_id)
        .bind(status)
        .bind(generation)
        .bind(speaker_bot_id)
        .bind(transcript_user)
        .bind(transcript_assistant)
        .bind(screen_control_meta)
        .bind(mark_completed)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|r| row_to_voice_turn(&r)).transpose()
    }

    pub async fn list_turns(&self, session_id: Uuid) -> Result<Vec<VoiceTurn>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, session_id, sequence, generation, speaker_bot_id, status,
                   transcript_user, transcript_assistant, screen_control_meta,
                   started_at, completed_at, created_at
            FROM voice_turns
            WHERE session_id = $1
            ORDER BY created_at ASC, sequence ASC
            "#,
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_voice_turn).collect()
    }

    // ------------------------------------------------------------------------
    // `03 system_settings(namespace = 'voice')`
    // ------------------------------------------------------------------------

    pub async fn get_voice_settings_raw(&self) -> Result<Option<(Value, i64)>, DbError> {
        let row = sqlx::query("SELECT value, version FROM system_settings WHERE namespace = $1")
            .bind(SettingsNamespace::Voice.as_str())
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(r) => {
                let val: Value = r.try_get("value")?;
                let ver: i64 = r.try_get("version")?;
                Ok(Some((val, ver)))
            }
            None => Ok(None),
        }
    }

    pub async fn save_voice_settings_raw(&self, value: &Value) -> Result<i64, DbError> {
        let version: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO system_settings (namespace, value, version, updated_at)
            VALUES ($1, $2, 1, now())
            ON CONFLICT (namespace) DO UPDATE
            SET value = EXCLUDED.value,
                version = system_settings.version + 1,
                updated_at = now()
            RETURNING version
            "#,
        )
        .bind(SettingsNamespace::Voice.as_str())
        .bind(value)
        .fetch_one(&self.pool)
        .await?;
        Ok(version)
    }
}

/// Encrypt a voice API key string into base64-encoded AES-256-GCM ciphertext for JSONB storage.
pub fn encrypt_voice_secret(auth_secret: &[u8], plaintext: &str) -> Result<String, DbError> {
    let raw = encrypt_secret(auth_secret, plaintext.as_bytes())?;
    Ok(STANDARD.encode(raw))
}

/// Decrypt a base64-encoded AES-256-GCM voice API key stored inside `system_settings(voice)`.
pub fn decrypt_voice_secret(auth_secret: &[u8], encoded: &str) -> Result<String, DbError> {
    let raw = STANDARD
        .decode(encoded)
        .map_err(|e| DbError::Crypto(format!("invalid base64 voice secret: {e}")))?;
    let bytes = decrypt_secret(auth_secret, &raw)?;
    String::from_utf8(bytes)
        .map_err(|e| DbError::Crypto(format!("invalid UTF-8 voice secret: {e}")))
}

fn row_to_voice_session(row: &sqlx::postgres::PgRow) -> Result<VoiceSession, DbError> {
    let status_raw: String = row.try_get("status")?;
    let status = status_raw
        .parse::<VoiceSessionStatus>()
        .unwrap_or(VoiceSessionStatus::Created);
    Ok(VoiceSession {
        id: row.try_get("id")?,
        owner_user_id: row.try_get("owner_user_id")?,
        channel_id: row.try_get("channel_id")?,
        bot_id: row.try_get("bot_id")?,
        participant_bot_ids: row.try_get("participant_bot_ids")?,
        mode: row.try_get("mode")?,
        provider_id: row.try_get("provider_id")?,
        provider_metadata: row.try_get("provider_metadata")?,
        status,
        started_at: row.try_get("started_at")?,
        ended_at: row.try_get("ended_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn row_to_voice_turn(row: &sqlx::postgres::PgRow) -> Result<VoiceTurn, DbError> {
    Ok(VoiceTurn {
        id: row.try_get("id")?,
        session_id: row.try_get("session_id")?,
        sequence: row.try_get("sequence")?,
        generation: row.try_get("generation")?,
        speaker_bot_id: row.try_get("speaker_bot_id")?,
        status: row.try_get("status")?,
        transcript_user: row.try_get("transcript_user")?,
        transcript_assistant: row.try_get("transcript_assistant")?,
        screen_control_meta: row.try_get("screen_control_meta")?,
        started_at: row.try_get("started_at")?,
        completed_at: row.try_get("completed_at")?,
        created_at: row.try_get("created_at")?,
    })
}
