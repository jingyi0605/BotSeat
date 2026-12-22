//! Domain 3 repository: channels, members, messages, notifications, rounds, deliveries, group tasks.

use botseat_core::models::{Channel, ChannelMember, ChannelMessage};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct ChannelRepo {
    pool: PgPool,
}

impl ChannelRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert_channel(&self, channel: &Channel) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO channels (
                id, kind, name, description, direct_key, group_mode, avatar_path,
                working_directory, notifications_muted, muted_through_notification_seq,
                hidden_from_sidebar, metadata, created_at, updated_at, archived_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
            "#,
        )
        .bind(channel.id)
        .bind(channel.kind.as_str())
        .bind(&channel.name)
        .bind(&channel.description)
        .bind(&channel.direct_key)
        .bind(channel.group_mode.as_str())
        .bind(&channel.avatar_path)
        .bind(&channel.working_directory)
        .bind(channel.notifications_muted)
        .bind(channel.muted_through_notification_seq)
        .bind(channel.hidden_from_sidebar)
        .bind(&channel.metadata)
        .bind(channel.created_at)
        .bind(channel.updated_at)
        .bind(channel.archived_at)
        .execute(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "channel_direct_key_conflict",
                "Channel direct_key already exists",
            )
        })?;
        Ok(())
    }

    pub async fn add_member(&self, member: &ChannelMember) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (channel_id, bot_id) DO UPDATE SET ordinal = EXCLUDED.ordinal
            "#,
        )
        .bind(member.channel_id)
        .bind(member.bot_id)
        .bind(member.ordinal)
        .bind(member.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn append_message(&self, msg: &ChannelMessage) -> Result<ChannelMessage, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO channel_messages (
                id, channel_id, sender_kind, sender_bot_id, source_run_id,
                conversation_source, upstream_item_id, message_status,
                client_id, client_id_scope, content, metadata, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
            RETURNING id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                      conversation_source, upstream_item_id, message_status,
                      client_id, client_id_scope, content, metadata, created_at, updated_at
            "#,
        )
        .bind(msg.id)
        .bind(msg.channel_id)
        .bind(msg.sender_kind.as_str())
        .bind(msg.sender_bot_id)
        .bind(msg.source_run_id)
        .bind(&msg.conversation_source)
        .bind(&msg.upstream_item_id)
        .bind(msg.message_status.as_str())
        .bind(&msg.client_id)
        .bind(&msg.client_id_scope)
        .bind(&msg.content)
        .bind(&msg.metadata)
        .bind(msg.created_at)
        .bind(msg.updated_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "duplicate_client_message",
                "Duplicate client_id in channel scope",
            )
        })?;

        row_to_message(&row)
    }

    pub async fn list_messages(&self, channel_id: Uuid) -> Result<Vec<ChannelMessage>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, sequence, channel_id, sender_kind, sender_bot_id, source_run_id,
                   conversation_source, upstream_item_id, message_status,
                   client_id, client_id_scope, content, metadata, created_at, updated_at
            FROM channel_messages
            WHERE channel_id = $1
            ORDER BY sequence ASC
            "#,
        )
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter().map(row_to_message).collect()
    }
}

fn row_to_message(row: &sqlx::postgres::PgRow) -> Result<ChannelMessage, DbError> {
    Ok(ChannelMessage {
        id: row.try_get("id")?,
        sequence: row.try_get("sequence")?,
        channel_id: row.try_get("channel_id")?,
        sender_kind: row.try_get::<String, _>("sender_kind")?.parse()?,
        sender_bot_id: row.try_get("sender_bot_id")?,
        source_run_id: row.try_get("source_run_id")?,
        conversation_source: row.try_get("conversation_source")?,
        upstream_item_id: row.try_get("upstream_item_id")?,
        message_status: row.try_get::<String, _>("message_status")?.parse()?,
        client_id: row.try_get("client_id")?,
        client_id_scope: row.try_get("client_id_scope")?,
        content: row.try_get("content")?,
        metadata: row.try_get("metadata")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
