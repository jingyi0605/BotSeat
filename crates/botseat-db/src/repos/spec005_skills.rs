//! Spec 005 Shared Skill Library, Bot-Private Skills, and Read-Only Plugin Skills (`FP-029`).

use botseat_core::error::CoreError;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::SavedSkill;
use chrono::Utc;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

#[derive(Debug, Clone)]
pub struct Spec005SkillRepo {
    pool: PgPool,
}

impl Spec005SkillRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list_skills(&self, bot_id: Option<Uuid>) -> Result<Vec<SavedSkill>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            FROM saved_skills
            WHERE ($1::uuid IS NULL OR bot_id IS NULL OR bot_id = $1)
            ORDER BY
                CASE
                    WHEN source_plugin_id IS NOT NULL THEN 2
                    WHEN bot_id IS NULL THEN 0
                    ELSE 1
                END ASC,
                slug ASC,
                id ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_skill).collect()
    }

    /// Deterministic sorted catalog loader for prompt cache stability (shared -> bot private -> plugin read-only).
    pub async fn load_deterministic_catalog_for_bot(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<SavedSkill>, DbError> {
        self.list_skills(Some(bot_id)).await
    }

    pub async fn get_skill(&self, skill_id: Uuid) -> Result<Option<SavedSkill>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            FROM saved_skills
            WHERE id = $1
            "#,
        )
        .bind(skill_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_skill).transpose()
    }

    /// Find a skill visible to `bot_id` (private, shared, or plugin) by UUID or slug.
    pub async fn find_skill_for_bot(
        &self,
        bot_id: Uuid,
        id_or_slug: &str,
    ) -> Result<Option<SavedSkill>, DbError> {
        let needle = id_or_slug.trim();
        if needle.is_empty() {
            return Ok(None);
        }
        if let Ok(uuid) = Uuid::parse_str(needle) {
            let row = sqlx::query(
                r#"
                SELECT id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
                FROM saved_skills
                WHERE id = $1 AND (bot_id IS NULL OR bot_id = $2)
                "#,
            )
            .bind(uuid)
            .bind(bot_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(r) = row {
                return Ok(Some(row_to_skill(&r)?));
            }
        }
        let norm = normalize_skill_slug(needle);
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            FROM saved_skills
            WHERE (bot_id IS NULL OR bot_id = $1)
              AND (slug = $2 OR slug = $3 OR lower(name) = lower($2))
            ORDER BY CASE WHEN bot_id = $1 THEN 0 WHEN source_plugin_id IS NULL THEN 1 ELSE 2 END ASC
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .bind(needle)
        .bind(&norm)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_skill).transpose()
    }

    /// Case-insensitive name duplicate check across shared + bot scope when creating a new skill.
    pub async fn find_skill_by_name_in_scope(
        &self,
        bot_id: Uuid,
        name: &str,
    ) -> Result<Option<SavedSkill>, DbError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            FROM saved_skills
            WHERE (bot_id IS NULL OR bot_id = $1) AND lower(name) = lower($2)
            LIMIT 1
            "#,
        )
        .bind(bot_id)
        .bind(trimmed)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_skill).transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_skill(
        &self,
        bot_id: Option<Uuid>,
        slug: &str,
        name: &str,
        description: Option<&str>,
        frontmatter: &Value,
        body: &str,
        source_plugin_id: Option<&str>,
    ) -> Result<SavedSkill, DbError> {
        let clean_slug = normalize_skill_slug(slug);
        if clean_slug.is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "invalid_skill_slug",
                "Skill slug must not be empty",
            )));
        }
        if name.trim().is_empty() || body.trim().is_empty() {
            return Err(DbError::Core(CoreError::validation(
                "invalid_skill",
                "Skill name and body must not be empty",
            )));
        }

        let id = new_uuid_v7();
        let now = Utc::now();
        let row = sqlx::query(
            r#"
            INSERT INTO saved_skills (
                id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
            RETURNING id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(bot_id)
        .bind(&clean_slug)
        .bind(name.trim())
        .bind(description)
        .bind(frontmatter)
        .bind(body)
        .bind(source_plugin_id)
        .bind(now)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "skill_slug_conflict",
                "A skill with this slug already exists in the same scope",
            )
        })?;
        row_to_skill(&row)
    }

    /// Update a custom skill; strictly rejects mutating plugin-installed read-only skills (`Spec 005` §4.2).
    pub async fn update_skill(
        &self,
        skill_id: Uuid,
        name: Option<&str>,
        description: Option<Option<&str>>,
        frontmatter: Option<&Value>,
        body: Option<&str>,
    ) -> Result<Option<SavedSkill>, DbError> {
        let Some(existing) = self.get_skill(skill_id).await? else {
            return Ok(None);
        };
        if existing.source_plugin_id.is_some() {
            return Err(DbError::Core(CoreError::forbidden(
                "plugin_skill_read_only",
                "Plugin-provided skills are read-only and cannot be modified directly",
            )));
        }
        let next_name = name.map(|s| s.trim().to_owned()).unwrap_or(existing.name);
        let next_desc = match description {
            Some(opt) => opt.map(str::to_owned),
            None => existing.description,
        };
        let next_fm = frontmatter.cloned().unwrap_or(existing.frontmatter);
        let next_body = body.map(str::to_owned).unwrap_or(existing.body);

        let row = sqlx::query(
            r#"
            UPDATE saved_skills
            SET name = $2, description = $3, frontmatter = $4, body = $5, updated_at = now()
            WHERE id = $1
            RETURNING id, bot_id, slug, name, description, frontmatter, body, source_plugin_id, created_at, updated_at
            "#,
        )
        .bind(skill_id)
        .bind(&next_name)
        .bind(&next_desc)
        .bind(&next_fm)
        .bind(&next_body)
        .fetch_one(&self.pool)
        .await?;
        Ok(Some(row_to_skill(&row)?))
    }

    /// Delete a custom skill; refuses to delete plugin-owned read-only skills (`Spec 005` §4.4).
    pub async fn delete_custom_skill(&self, skill_id: Uuid) -> Result<bool, DbError> {
        let Some(existing) = self.get_skill(skill_id).await? else {
            return Ok(false);
        };
        if existing.source_plugin_id.is_some() {
            return Err(DbError::Core(CoreError::forbidden(
                "plugin_skill_read_only",
                "Plugin-provided skills are read-only and cannot be deleted via custom skill API",
            )));
        }
        let affected = sqlx::query("DELETE FROM saved_skills WHERE id = $1")
            .bind(skill_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected == 1)
    }
}

pub fn normalize_skill_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn row_to_skill(r: &sqlx::postgres::PgRow) -> Result<SavedSkill, DbError> {
    Ok(SavedSkill {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        slug: r.try_get("slug")?,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        frontmatter: r.try_get("frontmatter")?,
        body: r.try_get("body")?,
        source_plugin_id: r.try_get("source_plugin_id")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
