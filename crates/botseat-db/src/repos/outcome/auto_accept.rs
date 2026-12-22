//! Repository operations for `outcome_auto_accept_rules` (`FP-042` Req 5.5).

use botseat_core::models::OutcomeAutoAcceptRule;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

impl OutcomeRepo {
    pub async fn list_auto_accept_rules(
        &self,
        owner_id: &str,
    ) -> Result<Vec<OutcomeAutoAcceptRule>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_id, name, routine_id, bot_id, source_kind, enabled,
                   match_count, last_matched_at, created_at, updated_at
            FROM outcome_auto_accept_rules
            WHERE owner_id = $1
            ORDER BY created_at DESC
            "#,
        )
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_rule).collect()
    }

    pub async fn get_auto_accept_rule(
        &self,
        rule_id: Uuid,
    ) -> Result<Option<OutcomeAutoAcceptRule>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, name, routine_id, bot_id, source_kind, enabled,
                   match_count, last_matched_at, created_at, updated_at
            FROM outcome_auto_accept_rules
            WHERE id = $1
            "#,
        )
        .bind(rule_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_rule).transpose()
    }

    pub async fn insert_auto_accept_rule(
        &self,
        rule: &OutcomeAutoAcceptRule,
    ) -> Result<OutcomeAutoAcceptRule, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO outcome_auto_accept_rules (
                id, owner_id, name, routine_id, bot_id, source_kind, enabled,
                match_count, last_matched_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            RETURNING id, owner_id, name, routine_id, bot_id, source_kind, enabled,
                      match_count, last_matched_at, created_at, updated_at
            "#,
        )
        .bind(rule.id)
        .bind(&rule.owner_id)
        .bind(&rule.name)
        .bind(rule.routine_id)
        .bind(rule.bot_id)
        .bind(&rule.source_kind)
        .bind(rule.enabled)
        .bind(rule.match_count)
        .bind(rule.last_matched_at)
        .bind(rule.created_at)
        .bind(rule.updated_at)
        .fetch_one(&self.pool)
        .await?;
        row_to_rule(&row)
    }

    pub async fn update_auto_accept_rule(
        &self,
        rule_id: Uuid,
        name: Option<&str>,
        routine_id: Option<Option<Uuid>>,
        bot_id: Option<Option<Uuid>>,
        source_kind: Option<Option<&str>>,
        enabled: Option<bool>,
    ) -> Result<OutcomeAutoAcceptRule, DbError> {
        let mut current = self.get_auto_accept_rule(rule_id).await?.ok_or_else(|| {
            DbError::Core(botseat_core::CoreError::not_found(
                "auto_accept_rule_not_found",
                "Auto-accept rule not found",
            ))
        })?;
        if let Some(n) = name {
            current.name = n.to_owned();
        }
        if let Some(r) = routine_id {
            current.routine_id = r;
        }
        if let Some(b) = bot_id {
            current.bot_id = b;
        }
        if let Some(sk) = source_kind {
            current.source_kind = sk.map(str::to_owned);
        }
        if let Some(en) = enabled {
            current.enabled = en;
        }

        let row = sqlx::query(
            r#"
            UPDATE outcome_auto_accept_rules
            SET name = $2,
                routine_id = $3,
                bot_id = $4,
                source_kind = $5,
                enabled = $6,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_id, name, routine_id, bot_id, source_kind, enabled,
                      match_count, last_matched_at, created_at, updated_at
            "#,
        )
        .bind(rule_id)
        .bind(&current.name)
        .bind(current.routine_id)
        .bind(current.bot_id)
        .bind(&current.source_kind)
        .bind(current.enabled)
        .fetch_one(&self.pool)
        .await?;
        row_to_rule(&row)
    }

    pub async fn delete_auto_accept_rule(
        &self,
        owner_id: &str,
        rule_id: Uuid,
    ) -> Result<bool, DbError> {
        let res =
            sqlx::query("DELETE FROM outcome_auto_accept_rules WHERE id = $1 AND owner_id = $2")
                .bind(rule_id)
                .bind(owner_id)
                .execute(&self.pool)
                .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Find the first enabled auto-accept rule matching `(owner_id, routine_id, bot_id, source_kind)`
    /// and atomically increment its `match_count` and `last_matched_at`.
    pub async fn match_and_increment_auto_accept_rule_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        owner_id: &str,
        routine_id: Option<Uuid>,
        bot_id: Option<Uuid>,
        source_kind: Option<&str>,
    ) -> Result<Option<OutcomeAutoAcceptRule>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_auto_accept_rules
            SET match_count = match_count + 1,
                last_matched_at = now(),
                updated_at = now()
            WHERE id = (
                SELECT id
                FROM outcome_auto_accept_rules
                WHERE owner_id = $1
                  AND enabled = true
                  AND (routine_id IS NULL OR routine_id = $2)
                  AND (bot_id IS NULL OR bot_id = $3)
                  AND (source_kind IS NULL OR source_kind = $4)
                  AND (
                      (routine_id IS NOT NULL AND routine_id = $2)
                      OR (bot_id IS NOT NULL AND bot_id = $3)
                  )
                ORDER BY created_at ASC
                LIMIT 1
            )
            RETURNING id, owner_id, name, routine_id, bot_id, source_kind, enabled,
                      match_count, last_matched_at, created_at, updated_at
            "#,
        )
        .bind(owner_id)
        .bind(routine_id)
        .bind(bot_id)
        .bind(source_kind)
        .fetch_optional(&mut **tx)
        .await?;

        row.as_ref().map(row_to_rule).transpose()
    }
}

fn row_to_rule(r: &sqlx::postgres::PgRow) -> Result<OutcomeAutoAcceptRule, DbError> {
    Ok(OutcomeAutoAcceptRule {
        id: r.try_get("id")?,
        owner_id: r.try_get("owner_id")?,
        name: r.try_get("name")?,
        routine_id: r.try_get("routine_id")?,
        bot_id: r.try_get("bot_id")?,
        source_kind: r.try_get("source_kind")?,
        enabled: r.try_get("enabled")?,
        match_count: r.try_get("match_count")?,
        last_matched_at: r.try_get("last_matched_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
