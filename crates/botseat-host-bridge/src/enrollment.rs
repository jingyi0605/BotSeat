//! Pure outbound HTTPS machine enrollment and long-poll relay client (`FP-091`).
//!
//! Zero inbound listening ports: initiates outbound `/enroll`, `/channel/connect`, `/channel/poll`,
//! `/channel/heartbeat`, `/channel/disconnect`, and `/channel/requests/:id/{body,response,failure}`.
//! Propagates server `cancelled` request IDs to per-request `CancellationToken`s and never replays
//! mutating requests across relay disconnects.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::enums::HostDeviceKind;
use botseat_core::host_bridge::{HostMessagesCapability, HostScreenCapability};
use bytes::Bytes;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineRelayCredentials {
    pub machine_id: Uuid,
    pub credential: String,
    #[serde(default)]
    pub connection_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollRequestPayload {
    pub machine_id: Uuid,
    pub label: String,
    pub device_kind: HostDeviceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRequestDescriptor {
    pub id: Uuid,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub has_body: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPollResponse {
    #[serde(default)]
    pub requests: Vec<RelayRequestDescriptor>,
    #[serde(default)]
    pub cancelled: Vec<Uuid>,
}

/// Pure outbound HTTPS relay client used by desktop and mobile hosts.
#[derive(Clone)]
pub struct MachineEnrollmentClient {
    server_url: String,
    http: Client,
    /// Dedicated streaming HTTP client for `<= 256 MiB` file transfers (connect + per-read timeouts,
    /// no 30s whole-request cap so large transfers over non-local links never time out prematurely).
    transfer_http: Client,
    client_capabilities: Option<String>,
    creds: Arc<Mutex<Option<MachineRelayCredentials>>>,
    active_cancellations: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl MachineEnrollmentClient {
    pub fn new(server_url: impl Into<String>) -> Result<Self, CoreError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| CoreError::unavailable("http_client_init", e.to_string()))?;
        let transfer_http = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| CoreError::unavailable("http_client_init", e.to_string()))?;
        Ok(Self {
            server_url: server_url.into().trim_end_matches('/').to_owned(),
            http,
            transfer_http,
            client_capabilities: None,
            creds: Arc::new(Mutex::new(None)),
            active_cancellations: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn with_client_capabilities(mut self, caps: impl Into<String>) -> Self {
        self.client_capabilities = Some(caps.into());
        self
    }

    pub async fn set_credentials(&self, creds: MachineRelayCredentials) {
        *self.creds.lock().await = Some(creds);
    }

    pub async fn credentials(&self) -> Option<MachineRelayCredentials> {
        self.creds.lock().await.clone()
    }

    /// Enroll this host machine using the owner's session bearer token.
    pub async fn enroll(
        &self,
        owner_bearer_token: &str,
        req: &EnrollRequestPayload,
    ) -> Result<MachineRelayCredentials, CoreError> {
        let url = format!("{}/api/v0/machines/enroll", self.server_url);
        let mut builder = self.http.post(&url).bearer_auth(owner_bearer_token);
        if let Some(ref caps) = self.client_capabilities {
            builder = builder.header("x-botseat-client-capabilities", caps);
        }
        let resp = builder
            .json(req)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("enroll_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(CoreError::forbidden(
                "enroll_rejected",
                format!("Enroll failed ({status}): {body}"),
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("enroll_parse_failed", e.to_string()))?;
        let machine_id = body["machineId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| {
                CoreError::unavailable("enroll_parse_failed", "Missing machineId in response")
            })?;
        let credential = body["credential"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable("enroll_parse_failed", "Missing credential in response")
            })?
            .to_owned();
        let creds = MachineRelayCredentials {
            machine_id,
            credential,
            connection_id: None,
        };
        *self.creds.lock().await = Some(creds.clone());
        Ok(creds)
    }

    /// Establish a relay channel connection (`/api/v0/machines/channel/connect`).
    pub async fn connect(&self) -> Result<Uuid, CoreError> {
        let creds = self.require_creds().await?;
        let url = format!("{}/api/v0/machines/channel/connect", self.server_url);
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .send()
            .await
            .map_err(|e| CoreError::unavailable("relay_connect_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let code = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::unauthorized(
                "machine_unauthorized",
                format!("Relay connect failed ({code}): {text}"),
            ));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("relay_connect_parse", e.to_string()))?;
        let conn_id = val["connectionId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| CoreError::unavailable("relay_connect_parse", "Missing connectionId"))?;
        if let Some(c) = self.creds.lock().await.as_mut() {
            c.connection_id = Some(conn_id);
        }
        Ok(conn_id)
    }

    /// Execute one outbound long-poll (`/api/v0/machines/channel/poll`) and automatically trigger
    /// cancellation tokens for any `cancelled` request IDs reported by the server.
    pub async fn poll(
        &self,
        label: &str,
        screen: Option<&HostScreenCapability>,
    ) -> Result<RelayPollResponse, CoreError> {
        self.poll_with_capabilities(label, screen, None).await
    }

    /// Execute one outbound long-poll reporting optional screen and macOS Messages capabilities.
    pub async fn poll_with_capabilities(
        &self,
        label: &str,
        screen: Option<&HostScreenCapability>,
        messages: Option<&HostMessagesCapability>,
    ) -> Result<RelayPollResponse, CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let active: Vec<Uuid> = self
            .active_cancellations
            .lock()
            .await
            .keys()
            .copied()
            .take(32)
            .collect();

        let url = format!("{}/api/v0/machines/channel/poll", self.server_url);
        let mut payload = serde_json::json!({
            "active": active,
            "label": label,
        });
        if let Some(s) = screen {
            let mut scr_obj = serde_json::json!({
                "enabled": s.enabled,
                "screenRecording": s.permissions.screen_recording,
                "accessibility": s.permissions.accessibility,
            });
            if let Some(sup) = s.supported {
                scr_obj["supported"] = serde_json::json!(sup);
            }
            if let Some(rr) = s.routes_ready {
                scr_obj["routesReady"] = serde_json::json!(rr);
            }
            payload["screen"] = scr_obj;
        }
        if let Some(m) = messages {
            payload["messages"] = serde_json::to_value(m).unwrap_or_else(|_| serde_json::json!({}));
        }

        let resp = self
            .http
            .post(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .json(&payload)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("relay_poll_failed", e.to_string()))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::unauthorized(
                "machine_unauthorized",
                format!("Relay poll failed ({status}): {text}"),
            ));
        }

        let parsed: RelayPollResponse = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("relay_poll_parse", e.to_string()))?;

        if !parsed.cancelled.is_empty() {
            let guard = self.active_cancellations.lock().await;
            for cid in &parsed.cancelled {
                if let Some(tok) = guard.get(cid) {
                    tok.cancel();
                }
            }
        }
        Ok(parsed)
    }

    pub async fn register_active_request(&self, req_id: Uuid) -> CancellationToken {
        let tok = CancellationToken::new();
        self.active_cancellations
            .lock()
            .await
            .insert(req_id, tok.clone());
        tok
    }

    pub async fn finish_active_request(&self, req_id: Uuid) {
        self.active_cancellations.lock().await.remove(&req_id);
    }

    pub async fn heartbeat(
        &self,
        label: &str,
        screen: Option<&HostScreenCapability>,
    ) -> Result<(), CoreError> {
        self.heartbeat_with_capabilities(label, screen, None).await
    }

    pub async fn heartbeat_with_capabilities(
        &self,
        label: &str,
        screen: Option<&HostScreenCapability>,
        messages: Option<&HostMessagesCapability>,
    ) -> Result<(), CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!("{}/api/v0/machines/channel/heartbeat", self.server_url);
        let mut payload = serde_json::json!({ "label": label });
        if let Some(s) = screen {
            let mut scr_obj = serde_json::json!({
                "enabled": s.enabled,
                "screenRecording": s.permissions.screen_recording,
                "accessibility": s.permissions.accessibility,
            });
            if let Some(sup) = s.supported {
                scr_obj["supported"] = serde_json::json!(sup);
            }
            if let Some(rr) = s.routes_ready {
                scr_obj["routesReady"] = serde_json::json!(rr);
            }
            payload["screen"] = scr_obj;
        }
        if let Some(m) = messages {
            payload["messages"] = serde_json::to_value(m).unwrap_or_else(|_| serde_json::json!({}));
        }
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .json(&payload)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("relay_heartbeat_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::unauthorized(
                "machine_unauthorized",
                format!("Heartbeat rejected ({})", resp.status()),
            ));
        }
        Ok(())
    }

    pub async fn disconnect(&self) -> Result<(), CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!("{}/api/v0/machines/channel/disconnect", self.server_url);
        let _ = self
            .http
            .post(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .send()
            .await;
        // Cancel all locally tracked requests on disconnect (never replay)
        for (_, tok) in self.active_cancellations.lock().await.drain() {
            tok.cancel();
        }
        if let Some(c) = self.creds.lock().await.as_mut() {
            c.connection_id = None;
        }
        Ok(())
    }

    pub async fn claim_request_body(&self, req_id: Uuid) -> Result<Bytes, CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!(
            "{}/api/v0/machines/channel/requests/{req_id}/body",
            self.server_url
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .send()
            .await
            .map_err(|e| CoreError::unavailable("relay_body_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::conflict(
                "machine_body_claimed",
                format!("Claim body failed ({})", resp.status()),
            ));
        }
        resp.bytes()
            .await
            .map_err(|e| CoreError::unavailable("relay_body_read", e.to_string()))
    }

    pub async fn submit_response(
        &self,
        req_id: Uuid,
        status: u16,
        content_type: &str,
        body: Bytes,
    ) -> Result<(), CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!(
            "{}/api/v0/machines/channel/requests/{req_id}/response",
            self.server_url
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .header("x-botseat-status", status.to_string())
            .header("content-type", content_type)
            .body(body)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("relay_response_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(CoreError::conflict(
                "machine_response_claimed",
                format!("Submit response failed ({})", resp.status()),
            ));
        }
        Ok(())
    }

    pub async fn submit_failure(&self, req_id: Uuid, reason: &str) -> Result<(), CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!(
            "{}/api/v0/machines/channel/requests/{req_id}/failure",
            self.server_url
        );
        let _ = self
            .http
            .post(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .json(&serde_json::json!({ "error": reason }))
            .send()
            .await;
        Ok(())
    }

    pub async fn fetch_browser_network_identity(&self) -> Result<Uuid, CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!(
            "{}/api/v0/machines/channel/browser-network-identity",
            self.server_url
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("browser_network_identity_failed", e.to_string())
            })?;
        if !resp.status().is_success() {
            return Err(CoreError::unauthorized(
                "machine_unauthorized",
                format!(
                    "Failed to fetch browser network identity ({})",
                    resp.status()
                ),
            ));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("browser_network_identity_parse", e.to_string()))?;
        val["deploymentId"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| {
                CoreError::unavailable("browser_network_identity_parse", "Invalid deploymentId")
            })
    }

    /// Stream-upload a host file (`O_NOFOLLOW`, `<= 256 MiB`) directly to
    /// `PUT /api/v0/machines/channel/file-transfer/{transfer_id}` (`CopyToBox`).
    pub async fn upload_file_transfer_stream(
        &self,
        transfer_id: Uuid,
        std_file: std::fs::File,
    ) -> Result<botseat_core::host_bridge::FileTransferCompleteResponse, CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let file = tokio::fs::File::from_std(std_file);
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(
            file,
            64 * 1024,
        ));
        let url = format!(
            "{}/api/v0/machines/channel/file-transfer/{transfer_id}",
            self.server_url
        );
        let resp = self
            .transfer_http
            .put(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .body(body)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_upload_failed", e.to_string()))?;
        if resp.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            return Err(CoreError::validation(
                "file_transfer_too_large",
                "Server rejected host upload: exceeds 256 MiB limit",
            ));
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::forbidden(
                "file_transfer_upload_rejected",
                format!("Host file upload rejected ({status}): {text}"),
            ));
        }
        resp.json::<botseat_core::host_bridge::FileTransferCompleteResponse>()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_parse", e.to_string()))
    }

    /// Stream-download a staged box file from
    /// `GET /api/v0/machines/channel/file-transfer/{transfer_id}` (`CopyFromBox`).
    /// Returns the raw `reqwest::Response` (for zero-RAM-buffering `bytes_stream()`) and optional
    /// `x-botseat-sha256` header.
    pub async fn download_file_transfer_response(
        &self,
        transfer_id: Uuid,
    ) -> Result<(reqwest::Response, Option<String>), CoreError> {
        let (creds, conn_id) = self.require_connected_creds().await?;
        let url = format!(
            "{}/api/v0/machines/channel/file-transfer/{transfer_id}",
            self.server_url
        );
        let resp = self
            .transfer_http
            .get(&url)
            .bearer_auth(&creds.credential)
            .header("x-botseat-machine-id", creds.machine_id.to_string())
            .header("x-botseat-connection-id", conn_id.to_string())
            .send()
            .await
            .map_err(|e| CoreError::unavailable("file_transfer_download_failed", e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::forbidden(
                "file_transfer_download_rejected",
                format!("Host file download rejected ({status}): {text}"),
            ));
        }
        let sha = resp
            .headers()
            .get("x-botseat-sha256")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok((resp, sha))
    }

    async fn require_creds(&self) -> Result<MachineRelayCredentials, CoreError> {
        self.creds.lock().await.clone().ok_or_else(|| {
            CoreError::unauthorized("machine_unauthorized", "Machine is not enrolled")
        })
    }

    async fn require_connected_creds(&self) -> Result<(MachineRelayCredentials, Uuid), CoreError> {
        let c = self.require_creds().await?;
        let cid = c.connection_id.ok_or_else(|| {
            CoreError::conflict(
                "machine_disconnected",
                "Machine relay channel is not connected",
            )
        })?;
        Ok((c, cid))
    }
}
