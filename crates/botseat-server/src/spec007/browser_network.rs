//! Host browser-network egress settings (`source_order` / `sourceOrder`) and WS tunnel endpoints (`FP-054`).

use axum::Json;
use axum::extract::{State, WebSocketUpgrade};
use axum::response::Response;
use botseat_core::enums::SettingsNamespace;
use botseat_core::network_policy::BrowserNetworkSettings;
use botseat_db::IdentityRepo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct PatchBrowserNetworkRequest {
    #[serde(default, alias = "deploymentId")]
    pub deployment_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, alias = "sourceOrder")]
    pub source_order: Option<Vec<String>>,
    #[serde(default, alias = "expectedRevision")]
    pub expected_revision: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserNetworkWireResponse {
    pub deployment_id: Option<String>,
    pub mode: String,
    pub source_order: Vec<String>,
    pub revision: i64,
    pub by_computer: std::collections::BTreeMap<String, Vec<String>>,
}

impl From<BrowserNetworkSettings> for BrowserNetworkWireResponse {
    fn from(s: BrowserNetworkSettings) -> Self {
        Self {
            deployment_id: s.deployment_id,
            mode: s.mode,
            source_order: s.source_order,
            revision: s.revision,
            by_computer: s.by_computer,
        }
    }
}

/// `GET /api/server-settings/browser-network`
pub async fn get_browser_network(
    State(state): State<AppState>,
) -> ApiResult<Json<BrowserNetworkWireResponse>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let current = repo
        .get_setting(SettingsNamespace::BrowserNetwork)
        .await?
        .and_then(|s| serde_json::from_value::<BrowserNetworkSettings>(s.value).ok())
        .unwrap_or_default();
    Ok(Json(current.into()))
}

/// `PATCH /api/server-settings/browser-network`
pub async fn patch_browser_network(
    State(state): State<AppState>,
    Json(req): Json<PatchBrowserNetworkRequest>,
) -> ApiResult<Json<BrowserNetworkWireResponse>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let existing = repo.get_setting(SettingsNamespace::BrowserNetwork).await?;
    let (db_ver, mut current) = match existing {
        Some(row) => (
            row.version,
            serde_json::from_value::<BrowserNetworkSettings>(row.value).unwrap_or_default(),
        ),
        None => (0, BrowserNetworkSettings::default()),
    };

    if let Some(exp) = req.expected_revision
        && current.revision != exp
    {
        return Err(ApiError::conflict(
            "browser_network_revision_conflict",
            format!("Expected revision {exp}, current is {}", current.revision),
        ));
    }

    if let Some(dep) = req.deployment_id {
        current.deployment_id = Some(dep);
    }
    if let Some(mode) = req.mode {
        current.mode = mode;
    }
    if let Some(order) = req.source_order {
        if order.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_source_order",
                "source_order must contain at least one egress source",
            ));
        }
        current.source_order = order;
    }
    current.revision += 1;

    let val: Value = serde_json::to_value(&current).map_err(|e| {
        ApiError::bad_request(
            "serialize_error",
            format!("Failed to serialize settings: {e}"),
        )
    })?;
    let cas = repo
        .cas_update_setting(SettingsNamespace::BrowserNetwork, db_ver, &val)
        .await?;
    if cas.is_none() {
        return Err(ApiError::conflict(
            "browser_network_revision_conflict",
            "Concurrent update to browser_network settings",
        ));
    }
    Ok(Json(current.into()))
}

/// `GET /api/machines/channel/browser-network` — Host machine WS egress share channel.
pub async fn ws_machine_browser_network(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|mut socket| async move {
        let _ = socket
            .send(axum::extract::ws::Message::Text(
                json!({ "type": "browser_network.ready", "role": "host_machine" })
                    .to_string()
                    .into(),
            ))
            .await;
        while let Some(Ok(msg)) = socket.recv().await {
            if matches!(msg, axum::extract::ws::Message::Close(_)) {
                break;
            }
        }
    })
}

/// `GET /api/internal/browser-network/channel` — Computer container internal WS tunnel channel.
pub async fn ws_internal_browser_network(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|mut socket| async move {
        let _ = socket
            .send(axum::extract::ws::Message::Text(
                json!({ "type": "browser_network.ready", "role": "computer" })
                    .to_string()
                    .into(),
            ))
            .await;
        while let Some(Ok(msg)) = socket.recv().await {
            if matches!(msg, axum::extract::ws::Message::Close(_)) {
                break;
            }
        }
    })
}
