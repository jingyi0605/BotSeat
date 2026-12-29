//! Domain 2 repository: bots, identity revisions, bot todos, memory facts/revisions/snapshots/curations, saved skills.

use botseat_core::enums::MemoryVisibility;
use botseat_core::models::{
    Bot, BotIdentityRevision, BotTodoItem, MemoryFact, MemoryRevision, SavedSkill,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct BotRepo {
    pool: PgPool,
}

impl BotRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert_bot(&self, bot: &Bot) -> Result<Bot, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO bots (
                id, owner_user_id, name, title, description, instructions, voice, icon, color,
                named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                default_working_directory, inference_config, drafting_policy, template_recipe,
                notify_level, preferences, created_at, updated_at, archived_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9,
                $10, $11, $12, $13, $14, $15, $16,
                $17, $18, $19, $20,
                $21, $22, $23, $24,
                $25, $26, $27, $28, $29
            )
            RETURNING id, owner_user_id, name, title, description, instructions, voice, icon, color,
                      named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                      ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                      default_working_directory, inference_config, drafting_policy, template_recipe,
                      notify_level, preferences, created_at, updated_at, archived_at
            "#,
        )
        .bind(bot.id)
        .bind(&bot.owner_user_id)
        .bind(&bot.name)
        .bind(&bot.title)
        .bind(&bot.description)
        .bind(&bot.instructions)
        .bind(&bot.voice)
        .bind(&bot.icon)
        .bind(&bot.color)
        .bind(&bot.named_by)
        .bind(bot.is_primary)
        .bind(bot.status.as_str())
        .bind(&bot.onboarding_status)
        .bind(bot.space_type.as_str())
        .bind(bot.enterprise_lifecycle.as_str())
        .bind(&bot.freeze_reason)
        .bind(bot.ownership_epoch)
        .bind(&bot.environment_mode)
        .bind(bot.target_computer_id)
        .bind(bot.required_isolation_rank)
        .bind(&bot.default_working_directory)
        .bind(&bot.inference_config)
        .bind(&bot.drafting_policy)
        .bind(&bot.template_recipe)
        .bind(&bot.notify_level)
        .bind(&bot.preferences)
        .bind(bot.created_at)
        .bind(bot.updated_at)
        .bind(bot.archived_at)
        .fetch_one(&self.pool)
        .await?;

        row_to_bot(&row)
    }

    pub async fn list_bots_by_owner(&self, owner_user_id: &str) -> Result<Vec<Bot>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, name, title, description, instructions, voice, icon, color,
                   named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                   ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                   default_working_directory, inference_config, drafting_policy, template_recipe,
                   notify_level, preferences, created_at, updated_at, archived_at
            FROM bots
            WHERE owner_user_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter().map(row_to_bot).collect()
    }

    /// List only currently active bots owned by `owner_user_id`
    /// (`archived_at IS NULL`, `status = 'active'`, `enterprise_lifecycle = 'active'`).
    pub async fn list_active_bots_by_owner(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<Bot>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, name, title, description, instructions, voice, icon, color,
                   named_by, is_primary, status, onboarding_status, space_type, enterprise_lifecycle, freeze_reason,
                   ownership_epoch, environment_mode, target_computer_id, required_isolation_rank,
                   default_working_directory, inference_config, drafting_policy, template_recipe,
                   notify_level, preferences, created_at, updated_at, archived_at
            FROM bots
            WHERE owner_user_id = $1
              AND archived_at IS NULL
              AND status = 'active'
              AND enterprise_lifecycle = 'active'
              AND COALESCE((preferences->>'hidden_from_sidebar')::boolean, false) = false
            ORDER BY is_primary DESC, created_at ASC, id ASC
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter().map(row_to_bot).collect()
    }

    pub async fn insert_identity_revision(&self, rev: &BotIdentityRevision) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO bot_identity_revisions (
                id, bot_id, ownership_epoch, content, source, run_id, restored_from_id, actor_user_id, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#,
        )
        .bind(rev.id)
        .bind(rev.bot_id)
        .bind(rev.ownership_epoch)
        .bind(&rev.content)
        .bind(&rev.source)
        .bind(rev.run_id)
        .bind(rev.restored_from_id)
        .bind(&rev.actor_user_id)
        .bind(rev.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn upsert_bot_todo(&self, item: &BotTodoItem) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO bot_todo_items (bot_id, id, content, status, position, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT (bot_id, id) DO UPDATE SET
                content = EXCLUDED.content,
                status = EXCLUDED.status,
                position = EXCLUDED.position,
                updated_at = EXCLUDED.updated_at
            "#,
        )
        .bind(item.bot_id)
        .bind(&item.id)
        .bind(&item.content)
        .bind(item.status.as_str())
        .bind(item.position)
        .bind(item.created_at)
        .bind(item.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_memory_fact(&self, fact: &MemoryFact) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO memory_facts (
                id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                fact, fact_hash, logical_id, source_ordinal, importance, origin,
                turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12, $13,
                $14, $15, $16, $17, $18, $19
            )
            "#,
        )
        .bind(fact.id)
        .bind(fact.bot_id)
        .bind(&fact.owner_user_id)
        .bind(&fact.namespace)
        .bind(fact.scope.as_str())
        .bind(fact.tier.as_str())
        .bind(fact.visibility_class.as_str())
        .bind(&fact.fact)
        .bind(&fact.fact_hash)
        .bind(&fact.logical_id)
        .bind(fact.source_ordinal)
        .bind(fact.importance)
        .bind(&fact.origin)
        .bind(&fact.turn_id)
        .bind(fact.source_outcome_id)
        .bind(fact.ownership_epoch)
        .bind(fact.deleted_at)
        .bind(fact.created_at)
        .bind(fact.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_active_memory_facts(
        &self,
        bot_id: Uuid,
        visibility: Option<MemoryVisibility>,
    ) -> Result<Vec<MemoryFact>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, owner_user_id, namespace, scope, tier, visibility_class,
                   fact, fact_hash, logical_id, source_ordinal, importance, origin,
                   turn_id, source_outcome_id, ownership_epoch, deleted_at, created_at, updated_at
            FROM memory_facts
            WHERE bot_id = $1
              AND deleted_at IS NULL
              AND ($2::text IS NULL OR visibility_class = $2)
            ORDER BY source_ordinal ASC, created_at ASC, id ASC
            "#,
        )
        .bind(bot_id)
        .bind(visibility.map(|v| v.as_str().to_owned()))
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<MemoryFact, DbError> {
                Ok(MemoryFact {
                    id: r.try_get("id")?,
                    bot_id: r.try_get("bot_id")?,
                    owner_user_id: r.try_get("owner_user_id")?,
                    namespace: r.try_get("namespace")?,
                    scope: r.try_get::<String, _>("scope")?.parse()?,
                    tier: r.try_get::<String, _>("tier")?.parse()?,
                    visibility_class: r.try_get::<String, _>("visibility_class")?.parse()?,
                    fact: r.try_get("fact")?,
                    fact_hash: r.try_get("fact_hash")?,
                    logical_id: r.try_get("logical_id")?,
                    source_ordinal: r.try_get("source_ordinal")?,
                    importance: r.try_get("importance")?,
                    origin: r.try_get("origin")?,
                    turn_id: r.try_get("turn_id")?,
                    source_outcome_id: r.try_get("source_outcome_id")?,
                    ownership_epoch: r.try_get("ownership_epoch")?,
                    deleted_at: r.try_get("deleted_at")?,
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    pub async fn bump_memory_revision(&self, scope: &str) -> Result<MemoryRevision, DbError> {
        let row = sqlx::query(
            r#"
            INSERT INTO memory_revisions (scope, revision, updated_at)
            VALUES ($1, 1, now())
            ON CONFLICT (scope) DO UPDATE SET
                revision = memory_revisions.revision + 1,
                updated_at = now()
            RETURNING scope, revision, updated_at
            "#,
        )
        .bind(scope)
        .fetch_one(&self.pool)
        .await?;

        Ok(MemoryRevision {
            scope: row.try_get("scope")?,
            revision: row.try_get("revision")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    pub async fn insert_saved_skill(&self, skill: &SavedSkill) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO saved_skills (
                id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
        )
        .bind(skill.id)
        .bind(skill.bot_id)
        .bind(&skill.slug)
        .bind(&skill.name)
        .bind(&skill.description)
        .bind(&skill.frontmatter)
        .bind(&skill.body)
        .bind(&skill.source_plugin_id)
        .bind(skill.created_at)
        .bind(skill.updated_at)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::from_sqlx_unique(e, "skill_slug_conflict", "Skill slug already exists in this scope"))?;
        Ok(())
    }
}

fn row_to_bot(row: &sqlx::postgres::PgRow) -> Result<Bot, DbError> {
    Ok(Bot {
        id: row.try_get("id")?,
        owner_user_id: row.try_get("owner_user_id")?,
        name: row.try_get("name")?,
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        instructions: row.try_get("instructions")?,
        voice: row.try_get("voice")?,
        icon: row.try_get("icon")?,
        color: row.try_get("color")?,
        named_by: row.try_get("named_by")?,
        is_primary: row.try_get("is_primary").unwrap_or(false),
        status: row.try_get::<String, _>("status")?.parse()?,
        onboarding_status: row.try_get("onboarding_status")?,
        space_type: row.try_get::<String, _>("space_type")?.parse()?,
        enterprise_lifecycle: row.try_get::<String, _>("enterprise_lifecycle")?.parse()?,
        freeze_reason: row.try_get("freeze_reason")?,
        ownership_epoch: row.try_get("ownership_epoch")?,
        environment_mode: row.try_get("environment_mode")?,
        target_computer_id: row.try_get("target_computer_id")?,
        required_isolation_rank: row.try_get("required_isolation_rank")?,
        default_working_directory: row.try_get("default_working_directory")?,
        inference_config: row.try_get("inference_config")?,
        drafting_policy: row.try_get("drafting_policy")?,
        template_recipe: row.try_get("template_recipe")?,
        notify_level: row.try_get("notify_level")?,
        preferences: row.try_get("preferences")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        archived_at: row.try_get("archived_at")?,
    })
}
