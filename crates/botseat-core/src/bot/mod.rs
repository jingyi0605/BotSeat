//! Pure domain rules for Bot lifecycle, role templates (`BotRecipe`), and identity revisions.

pub mod identity;
pub mod recipe;

pub use identity::{
    IdentityWriteDecision, IdentityWriteInput, MAX_IDENTITY_CHARS, MAX_IDENTITY_REVISIONS,
    evaluate_identity_write,
};
pub use recipe::{
    BotRecipe, BotRecipeMemory, BotRecipePlugin, BotRecipeProfile, BotRecipeRoutine,
    BotRecipeSkill, BotRecipeVisibility, ENTERPRISE_FORBIDDEN_RECIPE_FIELDS,
    MAX_RECIPE_ITEM_LIST_LEN, MAX_RECIPE_TOTAL_CHARS, parse_and_validate_recipe,
    sanitize_recipe_for_enterprise,
};
