//! Deterministic parallel skills catalog loader for prompt cache stability (`FP-029`).
//! Combines read-only managed skills (embedded in `botseat-core`), shared user skills,
//! bot-private skills, and read-only plugin skills in a 100% deterministic order.

use botseat_core::models::SavedSkill;
use botseat_core::tool_contracts::ToolContractRegistry;
use botseat_db::{DbError, Spec005SkillRepo};
use sqlx::PgPool;
use uuid::Uuid;

/// Load shared, bot-private, and read-only plugin skills in a 100% deterministic order,
/// combine with embedded read-only managed skills, and format into a stable prompt catalog block.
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
    let managed = ToolContractRegistry::global().managed_skills();
    if skills.is_empty() && managed.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "<skills_catalog>".to_owned(),
        "Read any skill's full instructions with `CallTool(\"builtin\", \"ReadSkill\", {\"slug\":\"<slug>\"})` (works with or without a sandbox). Managed and plugin skills are read-only.".to_owned(),
    ];
    for m in managed {
        lines.push(format!(
            "- [managed] {} ({}): {}",
            m.id, m.name, m.description
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_catalog_includes_managed_routines_and_read_skill_guidance() {
        let rendered = render_skills_catalog(&[]);
        assert!(rendered.contains("<skills_catalog>"));
        assert!(rendered.contains("ReadSkill"));
        assert!(rendered.contains("[managed] routines"));
        assert!(rendered.contains("[managed] skill-authoring"));
    }
}
