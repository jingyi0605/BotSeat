//! Deterministic parallel skills catalog loader for prompt cache stability (`FP-029`).

use botseat_core::models::SavedSkill;
use botseat_db::{DbError, Spec005SkillRepo};
use sqlx::PgPool;
use uuid::Uuid;

/// Load shared, bot-private, and read-only plugin skills in a 100% deterministic order
/// and format them into a stable prompt catalog block (for main bots and subagents).
pub async fn load_and_format_skills_catalog(
    pool: &PgPool,
    bot_id: Uuid,
) -> Result<(Vec<SavedSkill>, String), DbError> {
    let repo = Spec005SkillRepo::new(pool.clone());
    let skills = repo.load_deterministic_catalog_for_bot(bot_id).await?;
    let rendered = render_skills_catalog(&skills);
    Ok((skills, rendered))
}

pub fn render_skills_catalog(skills: &[SavedSkill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut lines = vec!["<skills_catalog>".to_owned()];
    for s in skills {
        let scope = if s.source_plugin_id.is_some() {
            "plugin"
        } else if s.bot_id.is_none() {
            "shared"
        } else {
            "private"
        };
        let desc = s.description.as_deref().unwrap_or("");
        lines.push(format!("- [{scope}] {} ({}): {}", s.slug, s.name, desc));
    }
    lines.push("</skills_catalog>".to_owned());
    lines.join("\n")
}
