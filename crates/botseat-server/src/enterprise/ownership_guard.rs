//! Enterprise Bot single-owner exclusivity & ownership-epoch guard with sanitized security
//! audit logging (`FP-080` Req 5.1).

use botseat_core::OwnershipGuard;
use botseat_core::enums::SpaceType;
use botseat_core::models::{Bot, NewEvent};
use botseat_db::EventLogRepo;
use serde_json::json;
use sqlx::PgPool;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};

/// Enforce `BotOwnershipGuard` on a loaded `Bot`.
/// - Personal bots (`space_type = personal`): zero regression, bypasses enterprise checks.
/// - Enterprise bots: checks `owner_user_id == auth.user_id`, `enterprise_lifecycle == active`,
///   and `x-botseat-ownership-epoch` (if provided) == `bot.ownership_epoch`.
/// - On denial: records a sanitized `bot.ownership.denied` audit event (audit write failure
///   NEVER converts `403`/`409` into `500` or bypasses denial).
pub async fn enforce_bot_ownership_with_audit(
    pool: &PgPool,
    auth: &AuthContext,
    bot: &Bot,
    action: &str,
) -> ApiResult<()> {
    let actor_epoch = auth.actor_ownership_epoch.unwrap_or(bot.ownership_epoch);
    match OwnershipGuard::check_bot_owner(
        &auth.user_id,
        &bot.owner_user_id,
        actor_epoch,
        bot.ownership_epoch,
        bot.enterprise_lifecycle,
    ) {
        Ok(()) => Ok(()),
        Err(core_err) => {
            if bot.space_type == SpaceType::Enterprise {
                let repo = EventLogRepo::new(pool.clone());
                let _ = repo
                    .append(&NewEvent {
                        topic: "bot.ownership.denied".to_owned(),
                        entity_id: Some(bot.id.to_string()),
                        payload: json!({
                            "botId": bot.id,
                            "action": action,
                            "actorUserId": auth.user_id,
                            "enterpriseId": auth.enterprise_id,
                            "actorEpoch": actor_epoch,
                            "botEpoch": bot.ownership_epoch,
                            "lifecycle": bot.enterprise_lifecycle.as_str(),
                            "errorCode": core_err.code(),
                        }),
                    })
                    .await;
            }
            Err(ApiError::from(core_err))
        }
    }
}
