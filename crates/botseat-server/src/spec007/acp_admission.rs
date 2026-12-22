//! Server-side ACP enterprise admission gate and short-lived single-turn Model Proxy token
//! manager (`FP-057`, 2026-12-22 security boundary).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::execution_env::{
    AcpAdmissionRequest, AcpEnterprisePolicy, validate_acp_admission,
};
use rand::RngCore;

use crate::error::ApiResult;

#[derive(Debug, Clone)]
pub struct AcpTurnTokenGrant {
    pub token: String,
    pub run_id: String,
    pub bot_id: String,
    pub owner_user_id: String,
    pub issued_at: Instant,
    pub ttl: Duration,
}

/// Manages short-lived single-turn route handles used by `AcpRuntimeAdapter` to call
/// worker's `/api/internal/acp-model-proxy/*` without ever seeing real LLM API keys.
#[derive(Default)]
pub struct AcpAdmissionService {
    tokens: Mutex<HashMap<String, AcpTurnTokenGrant>>,
}

impl AcpAdmissionService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enforce enterprise Fail-Closed ACP admission and mint a short-lived single-turn token.
    pub fn admit_and_issue_turn_token(
        &self,
        req: &AcpAdmissionRequest,
        policy: Option<&AcpEnterprisePolicy>,
        run_id: String,
        bot_id: String,
        owner_user_id: String,
        ttl: Duration,
    ) -> ApiResult<AcpTurnTokenGrant> {
        validate_acp_admission(req, policy)?;

        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        let token = format!("acpt_{}", URL_SAFE_NO_PAD.encode(bytes));
        let grant = AcpTurnTokenGrant {
            token: token.clone(),
            run_id,
            bot_id,
            owner_user_id,
            issued_at: Instant::now(),
            ttl,
        };
        self.tokens
            .lock()
            .expect("acp token mutex")
            .insert(token, grant.clone());
        Ok(grant)
    }

    pub fn verify_turn_token(&self, token: &str) -> Option<AcpTurnTokenGrant> {
        let mut map = self.tokens.lock().expect("acp token mutex");
        let grant = map.get(token)?;
        if grant.issued_at.elapsed() >= grant.ttl {
            map.remove(token);
            return None;
        }
        Some(grant.clone())
    }

    /// Immediately revoke all tokens for a cancelled run or handed-over bot.
    pub fn revoke_for_run(&self, run_id: &str) -> usize {
        let mut map = self.tokens.lock().expect("acp token mutex");
        let before = map.len();
        map.retain(|_, g| g.run_id != run_id);
        before - map.len()
    }

    pub fn revoke_for_bot(&self, bot_id: &str) -> usize {
        let mut map = self.tokens.lock().expect("acp token mutex");
        let before = map.len();
        map.retain(|_, g| g.bot_id != bot_id);
        before - map.len()
    }
}
