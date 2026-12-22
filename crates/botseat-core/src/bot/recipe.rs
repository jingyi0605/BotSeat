//! `BotRecipe` validation and recursive enterprise sanitization (25 forbidden fields).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::enums::SpaceType;
use crate::error::CoreError;

pub const MAX_RECIPE_TOTAL_CHARS: usize = 200_000;
pub const MAX_RECIPE_ITEM_LIST_LEN: usize = 100;
pub const MAX_PROFILE_NAME_CHARS: usize = 120;
pub const MAX_PROFILE_DESCRIPTION_CHARS: usize = 2_000;
pub const MAX_MEMORY_CONTENT_CHARS: usize = 4_000;
pub const MAX_SKILL_NAME_CHARS: usize = 80;
pub const MAX_SKILL_CONTENT_CHARS: usize = 32_000;
pub const MAX_ROUTINE_CONTENT_CHARS: usize = 32_000;

/// Exact list of 25 sensitive, model-binding, budget, approval, and host-binding keys
/// recursively stripped before any `BotRecipe` enters or leaves an enterprise space.
pub const ENTERPRISE_FORBIDDEN_RECIPE_FIELDS: &[&str] = &[
    "model",
    "modelId",
    "model_id",
    "inferenceConfig",
    "inference_config",
    "inferenceProvider",
    "inference_provider",
    "provider",
    "providerId",
    "provider_id",
    "apiKey",
    "api_key",
    "secret",
    "secrets",
    "credentials",
    "token",
    "accessToken",
    "access_token",
    "budget",
    "budgetLimit",
    "approvalHistory",
    "approval_history",
    "hostMachineId",
    "host_machine_id",
    "targetComputerId",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotRecipeVisibility {
    Team,
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecipeProfile {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_shape: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecipeMemory {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecipeSkill {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecipeRoutine {
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub description: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecipePlugin {
    pub plugin_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRecipe {
    pub profile: BotRecipeProfile,
    #[serde(default)]
    pub memory: Vec<BotRecipeMemory>,
    #[serde(default)]
    pub skills: Vec<BotRecipeSkill>,
    #[serde(default)]
    pub routines: Vec<BotRecipeRoutine>,
    #[serde(default)]
    pub plugins: Vec<BotRecipePlugin>,
    pub visibility: BotRecipeVisibility,
}

/// Recursively strip all 25 forbidden model, credential, budget, approval, and host fields
/// from an arbitrary JSON recipe payload for enterprise space import/export.
pub fn sanitize_recipe_for_enterprise(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut clean = Map::with_capacity(map.len());
            for (k, v) in map {
                if ENTERPRISE_FORBIDDEN_RECIPE_FIELDS.contains(&k.as_str()) {
                    continue;
                }
                clean.insert(k.clone(), sanitize_recipe_for_enterprise(v));
            }
            Value::Object(clean)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_recipe_for_enterprise).collect()),
        other => other.clone(),
    }
}

/// Validate a raw JSON `BotRecipe` value, optionally sanitizing it first in enterprise spaces,
/// and return the validated `BotRecipe` (filtering out `[note]`/`[episode]` memories or rejecting invalid kinds).
pub fn parse_and_validate_recipe(
    raw: &Value,
    space_type: SpaceType,
) -> Result<BotRecipe, CoreError> {
    let cleaned = if space_type == SpaceType::Enterprise {
        sanitize_recipe_for_enterprise(raw)
    } else {
        raw.clone()
    };

    let serialized = serde_json::to_string(&cleaned).map_err(|e| {
        CoreError::validation(
            "invalid_bot_recipe",
            format!("Failed to serialize recipe: {e}"),
        )
    })?;
    if serialized.chars().count() > MAX_RECIPE_TOTAL_CHARS {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("BotRecipe exceeds maximum length of {MAX_RECIPE_TOTAL_CHARS} characters"),
        ));
    }

    let mut recipe: BotRecipe = serde_json::from_value(cleaned).map_err(|e| {
        CoreError::validation(
            "invalid_bot_recipe",
            format!("Invalid BotRecipe structure: {e}"),
        )
    })?;

    let name_len = recipe.profile.name.trim().chars().count();
    if name_len == 0 || name_len > MAX_PROFILE_NAME_CHARS {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("profile.name must be 1..={MAX_PROFILE_NAME_CHARS} characters"),
        ));
    }
    if recipe.profile.description.chars().count() > MAX_PROFILE_DESCRIPTION_CHARS {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("profile.description exceeds {MAX_PROFILE_DESCRIPTION_CHARS} characters"),
        ));
    }

    if recipe.memory.len() > MAX_RECIPE_ITEM_LIST_LEN {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("memory exceeds {MAX_RECIPE_ITEM_LIST_LEN} items"),
        ));
    }
    if recipe.skills.len() > MAX_RECIPE_ITEM_LIST_LEN {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("skills exceeds {MAX_RECIPE_ITEM_LIST_LEN} items"),
        ));
    }
    if recipe.routines.len() > MAX_RECIPE_ITEM_LIST_LEN {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("routines exceeds {MAX_RECIPE_ITEM_LIST_LEN} items"),
        ));
    }
    if recipe.plugins.len() > MAX_RECIPE_ITEM_LIST_LEN {
        return Err(CoreError::validation(
            "invalid_bot_recipe",
            format!("plugins exceeds {MAX_RECIPE_ITEM_LIST_LEN} items"),
        ));
    }

    // Filter out [note]/[episode] entries and validate allowed memory kinds (`profile` / `log`)
    let mut filtered_memory = Vec::with_capacity(recipe.memory.len());
    for item in recipe.memory {
        if let Some(kind) = item.kind.as_deref() {
            let lower = kind.trim().to_ascii_lowercase();
            if lower == "note" || lower == "episode" {
                continue;
            }
            if lower != "profile" && lower != "log" {
                return Err(CoreError::validation(
                    "invalid_bot_recipe",
                    format!("Unsupported recipe memory kind '{kind}'; only profile/log allowed"),
                ));
            }
        }
        let trimmed = item.content.trim();
        if trimmed.starts_with("[note]") || trimmed.starts_with("[episode]") {
            continue;
        }
        if trimmed.is_empty() || trimmed.chars().count() > MAX_MEMORY_CONTENT_CHARS {
            return Err(CoreError::validation(
                "invalid_bot_recipe",
                format!("memory.content must be 1..={MAX_MEMORY_CONTENT_CHARS} characters"),
            ));
        }
        filtered_memory.push(item);
    }
    recipe.memory = filtered_memory;

    for skill in &recipe.skills {
        let slen = skill.name.trim().chars().count();
        if slen == 0 || slen > MAX_SKILL_NAME_CHARS {
            return Err(CoreError::validation(
                "invalid_bot_recipe",
                format!("skill.name must be 1..={MAX_SKILL_NAME_CHARS} characters"),
            ));
        }
        if skill.content.trim().is_empty()
            || skill.content.chars().count() > MAX_SKILL_CONTENT_CHARS
        {
            return Err(CoreError::validation(
                "invalid_bot_recipe",
                format!("skill.content must be 1..={MAX_SKILL_CONTENT_CHARS} characters"),
            ));
        }
    }

    for routine in &recipe.routines {
        if routine.slug.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_bot_recipe",
                "routine.slug must not be empty",
            ));
        }
        if routine.content.trim().is_empty()
            || routine.content.chars().count() > MAX_ROUTINE_CONTENT_CHARS
        {
            return Err(CoreError::validation(
                "invalid_bot_recipe",
                format!("routine.content must be 1..={MAX_ROUTINE_CONTENT_CHARS} characters"),
            ));
        }
    }

    for plugin in &recipe.plugins {
        if plugin.plugin_id.trim().is_empty() {
            return Err(CoreError::validation(
                "invalid_bot_recipe",
                "plugin.pluginId must not be empty",
            ));
        }
    }

    Ok(recipe)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn enterprise_sanitization_strips_all_25_forbidden_fields_recursively() {
        assert_eq!(ENTERPRISE_FORBIDDEN_RECIPE_FIELDS.len(), 25);

        let mut root = Map::new();
        root.insert(
            "profile".to_owned(),
            json!({
                "name": "Research Analyst",
                "description": "Helps summarize filings",
                "model": "gpt-5",
                "apiKey": "sk-secret",
            }),
        );
        let mut nested_dirty = Map::new();
        for field in ENTERPRISE_FORBIDDEN_RECIPE_FIELDS {
            root.insert((*field).to_owned(), json!("forbidden-value"));
            nested_dirty.insert((*field).to_owned(), json!("nested-forbidden"));
        }
        root.insert("visibility".to_owned(), json!("team"));
        root.insert("memory".to_owned(), json!([]));
        root.insert("skills".to_owned(), json!([]));
        root.insert("routines".to_owned(), json!([]));
        root.insert("plugins".to_owned(), json!([]));
        root.insert("extraNested".to_owned(), Value::Object(nested_dirty));

        let sanitized = sanitize_recipe_for_enterprise(&Value::Object(root));
        let serialized = serde_json::to_string(&sanitized).unwrap();
        for field in ENTERPRISE_FORBIDDEN_RECIPE_FIELDS {
            assert!(
                !serialized.contains(&format!("\"{field}\"")),
                "field {field} leaked after sanitization"
            );
        }

        let parsed = parse_and_validate_recipe(&sanitized, SpaceType::Enterprise).unwrap();
        assert_eq!(parsed.profile.name, "Research Analyst");
        assert_eq!(parsed.visibility, BotRecipeVisibility::Team);
    }

    #[test]
    fn filters_note_and_episode_memories_and_enforces_limits() {
        let raw = json!({
            "profile": { "name": "Helper", "description": "desc" },
            "memory": [
                { "kind": "profile", "content": "Prefers concise summaries" },
                { "kind": "note", "content": "Private scratchpad" },
                { "kind": "log", "content": "[episode] transient turn" },
                { "kind": "log", "content": "Completed Q1 audit" }
            ],
            "skills": [],
            "routines": [],
            "plugins": [],
            "visibility": "public"
        });
        let recipe = parse_and_validate_recipe(&raw, SpaceType::Personal).unwrap();
        assert_eq!(recipe.memory.len(), 2);
        assert_eq!(recipe.memory[0].content, "Prefers concise summaries");
        assert_eq!(recipe.memory[1].content, "Completed Q1 audit");

        let bad_kind = json!({
            "profile": { "name": "Helper", "description": "desc" },
            "memory": [{ "kind": "secret_tier", "content": "x" }],
            "visibility": "team"
        });
        assert!(parse_and_validate_recipe(&bad_kind, SpaceType::Personal).is_err());
    }
}
