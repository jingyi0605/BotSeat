//! Authentication, session lifecycle, owner-credentials CLI handler, origin/rate-limit guard,
//! Enterprise Hub dual-prefix Ed25519 proxy verification, and internal control token guard.

pub mod credentials;
pub mod hub_proxy;
pub mod internal;
pub mod origin;
pub mod routes;
pub mod session;
pub(crate) mod setup;

use botseat_core::enums::{SessionSource, SpaceType};
use botseat_core::{SpaceContext, SpacePolicyState};

/// Authenticated principal injected into request extensions by the auth middleware.
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: String,
    pub username: Option<String>,
    pub session_id: Option<String>,
    pub source: SessionSource,
    pub is_owner: bool,
    pub explicit_bearer: bool,
    pub enterprise_id: Option<String>,
    pub space_type: SpaceType,
    pub policy_state: SpacePolicyState,
    pub actor_ownership_epoch: Option<i32>,
    /// Verified client type (`desktop` / `web` / `mobile`) propagated via Hub Ed25519 proxy context.
    pub client_type: Option<String>,
}

impl AuthContext {
    pub fn space_context(&self) -> SpaceContext {
        match self.space_type {
            SpaceType::Personal => SpaceContext::personal(self.user_id.clone()),
            SpaceType::Enterprise => SpaceContext::enterprise(
                self.enterprise_id.clone().unwrap_or_default(),
                self.user_id.clone(),
                self.policy_state,
            ),
        }
    }
}
