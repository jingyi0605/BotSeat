//! ACP tool callback gateway enforcing host permissions & pre-registering external side effects (`FP-057`).

use std::collections::BTreeSet;
use std::sync::Mutex;

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SideEffectRecord {
    pub action_id: String,
    pub run_id: String,
    pub bot_id: String,
    pub action_type: String,
    pub classification: String,
    pub target_summary: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpToolCallRequest {
    pub action_id: String,
    pub run_id: String,
    pub bot_id: String,
    pub tool_name: String,
    pub classification: String,
    pub target_summary: String,
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpToolCallResponse {
    pub allowed: bool,
    pub pre_registered_side_effect: Option<SideEffectRecord>,
}

/// Host-side bridge governing tool callbacks from external ACP subprocesses.
pub struct AcpToolBridge {
    denied_tools: BTreeSet<String>,
    recorded_side_effects: Mutex<Vec<SideEffectRecord>>,
}

impl Default for AcpToolBridge {
    fn default() -> Self {
        let denied_tools = [
            "events.pollTool",
            "drafts.tool",
            "notifications.deliverTool",
            "messaging.send",
            "deviceLink.pair",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        Self {
            denied_tools,
            recorded_side_effects: Mutex::new(Vec::new()),
        }
    }
}

impl AcpToolBridge {
    pub fn authorize_and_preregister(
        &self,
        req: &AcpToolCallRequest,
    ) -> Result<AcpToolCallResponse, CoreError> {
        if self.denied_tools.contains(&req.tool_name) {
            return Err(CoreError::forbidden(
                "acp_tool_forbidden",
                format!(
                    "ACP subprocess is forbidden from invoking host tool '{}'",
                    req.tool_name
                ),
            ));
        }

        let side_effect = if req.classification == "external_side_effect" {
            let rec = SideEffectRecord {
                action_id: req.action_id.clone(),
                run_id: req.run_id.clone(),
                bot_id: req.bot_id.clone(),
                action_type: req.tool_name.clone(),
                classification: req.classification.clone(),
                target_summary: req.target_summary.clone(),
                state: "pending_verify".to_owned(),
            };
            self.recorded_side_effects
                .lock()
                .expect("side effects mutex")
                .push(rec.clone());
            Some(rec)
        } else {
            None
        };

        Ok(AcpToolCallResponse {
            allowed: true,
            pre_registered_side_effect: side_effect,
        })
    }

    pub fn confirm_side_effect(&self, action_id: &str) -> bool {
        let mut list = self
            .recorded_side_effects
            .lock()
            .expect("side effects mutex");
        if let Some(rec) = list.iter_mut().find(|r| r.action_id == action_id) {
            rec.state = "confirmed".to_owned();
            return true;
        }
        false
    }

    pub fn pending_side_effects(&self, run_id: &str) -> Vec<SideEffectRecord> {
        self.recorded_side_effects
            .lock()
            .expect("side effects mutex")
            .iter()
            .filter(|r| r.run_id == run_id && r.state == "pending_verify")
            .cloned()
            .collect()
    }
}
