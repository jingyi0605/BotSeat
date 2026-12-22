//! Fail-Closed high-risk confirmation countdown coordinator (`FP-090`).
//!
//! Any cancel, window close, overlay error, cancellation token, or countdown expiry
//! strictly rejects the action (`confirmation_cancelled` / `confirmation_timeout`) and
//! forbids automatic retry.

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{HighRiskAssessment, HighRiskCategory};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ConfirmPrompt {
    pub call_id: String,
    pub voice_session_id: Option<String>,
    pub category: HighRiskCategory,
    pub reason: String,
    pub target_summary: String,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmDecision {
    Confirmed,
    Cancelled,
    Timeout,
}

/// Injectable desktop confirmation overlay UI responder (Tauri always-on-top non-focus-stealing
/// countdown dialog in production; scripted responder in tests).
#[async_trait]
pub trait ConfirmResponder: Send + Sync {
    async fn prompt(&self, prompt: ConfirmPrompt, cancel: CancellationToken) -> ConfirmDecision;
}

/// Default Fail-Closed responder when no confirmation overlay UI is attached: always cancels.
#[derive(Debug, Default, Clone, Copy)]
pub struct FailClosedTimeoutResponder;

#[async_trait]
impl ConfirmResponder for FailClosedTimeoutResponder {
    async fn prompt(&self, _prompt: ConfirmPrompt, _cancel: CancellationToken) -> ConfirmDecision {
        ConfirmDecision::Cancelled
    }
}

/// Coordinate a single high-risk action confirmation with hard countdown timeout and Fail-Closed semantics.
pub async fn request_high_risk_confirmation(
    responder: &dyn ConfirmResponder,
    call_id: &str,
    voice_session_id: Option<&str>,
    assessment: &HighRiskAssessment,
    timeout_ms: u64,
    cancel: &CancellationToken,
) -> Result<(), CoreError> {
    if cancel.is_cancelled() {
        return Err(CoreError::conflict(
            "confirmation_cancelled",
            "High-risk confirmation cancelled before display; do not retry automatically",
        ));
    }

    let prompt = ConfirmPrompt {
        call_id: call_id.to_owned(),
        voice_session_id: voice_session_id.map(str::to_owned),
        category: assessment.category,
        reason: assessment.reason.clone(),
        target_summary: assessment.target_summary.clone(),
        timeout_ms,
    };

    let decision = tokio::select! {
        biased;
        _ = cancel.cancelled() => ConfirmDecision::Cancelled,
        res = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            responder.prompt(prompt, cancel.clone()),
        ) => {
            match res {
                Ok(d) => d,
                Err(_) => ConfirmDecision::Timeout,
            }
        }
    };

    match decision {
        ConfirmDecision::Confirmed => Ok(()),
        ConfirmDecision::Cancelled => Err(CoreError::conflict(
            "confirmation_cancelled",
            format!(
                "User cancelled high-risk '{}' action ({}); do not retry automatically",
                assessment.category.as_str(),
                assessment.target_summary
            ),
        )),
        ConfirmDecision::Timeout => Err(CoreError::conflict(
            "confirmation_timeout",
            format!(
                "High-risk '{}' confirmation timed out after {} ms; do not retry automatically",
                assessment.category.as_str(),
                timeout_ms
            ),
        )),
    }
}
