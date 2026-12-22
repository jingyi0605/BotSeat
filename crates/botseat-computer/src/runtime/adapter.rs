//! Unified `AgentRuntimeAdapter` trait and `RuntimeRegistry` (`native` + `acp`, NO legacy `pi` mapping).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::SpaceType;
use botseat_core::execution_env::{AcpEnterprisePolicy, RuntimeEngineKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerTurnRequest {
    pub run_id: String,
    pub bot_id: String,
    #[serde(default)]
    pub invocation_id: Option<String>,
    #[serde(default)]
    pub computer_id: Option<String>,
    #[serde(default)]
    pub runtime_engine: RuntimeEngineKind,
    #[serde(default)]
    pub adapter_id: Option<String>,
    #[serde(default)]
    pub adapter_version: Option<String>,
    #[serde(default)]
    pub model_source_mode: Option<String>,
    #[serde(default)]
    pub requires_personal_login: bool,
    #[serde(default)]
    pub space_type: Option<SpaceType>,
    #[serde(default)]
    pub enterprise_policy: Option<AcpEnterprisePolicy>,
    /// Short-lived single-turn route handle pointing to worker `/api/internal/acp-model-proxy/*`.
    #[serde(default)]
    pub acp_model_proxy_url: Option<String>,
    #[serde(default)]
    pub acp_turn_token: Option<String>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub ownership_epoch: i32,
    /// Optional voice-room streaming speech configuration (`FP-069`, `P0-5`).
    #[serde(default)]
    pub voice_speech: bool,
    #[serde(default)]
    pub voice_session_id: Option<String>,
    #[serde(default)]
    pub voice_turn_id: Option<String>,
    #[serde(default)]
    pub voice_channel_id: Option<String>,
    #[serde(default)]
    pub voice_callback_url: Option<String>,
    #[serde(default)]
    pub voice_callback_token: Option<String>,
    /// Optional request source (e.g. `"voice-digest-silent"`, `P1-2`) and candidate tool whitelist.
    #[serde(default)]
    pub request_source: Option<String>,
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerTurnEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
}

#[async_trait]
pub trait AgentRuntimeAdapter: Send + Sync {
    fn engine_kind(&self) -> RuntimeEngineKind;
    async fn execute_turn(
        &self,
        req: &ComputerTurnRequest,
    ) -> Result<Vec<ComputerTurnEvent>, CoreError>;
    async fn cancel_turn(&self, run_id: &str) -> bool;
}

/// Registry dispatching `native` vs `acp` turns cleanly without any legacy `pi` alias.
#[derive(Default)]
pub struct RuntimeRegistry {
    adapters: HashMap<String, Arc<dyn AgentRuntimeAdapter>>,
}

impl RuntimeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, adapter: Arc<dyn AgentRuntimeAdapter>) {
        self.adapters
            .insert(adapter.engine_kind().as_str().to_owned(), adapter);
    }

    pub fn get(&self, kind: RuntimeEngineKind) -> Option<Arc<dyn AgentRuntimeAdapter>> {
        self.adapters.get(kind.as_str()).cloned()
    }

    pub fn registered_engines(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.adapters.keys().cloned().collect();
        keys.sort();
        keys
    }
}
