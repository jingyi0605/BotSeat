//! Unified canonical BotSeat Hub HTTP client for Spec 011 (`FP-077` .. `FP-082`).
//!
//! Strictly uses canonical `x-botseat-*` and `x-hub-internal-token` headers.
//! Zero legacy `OUTCOMEGO_*` / `x-outcomego-*` headers or fallback profiles.

use std::time::Duration;

use botseat_core::enterprise::HandoverAuthorityReceipt;
use botseat_core::normalize_enterprise_error_code;
use botseat_db::HubAuthoritativeBotRecord;
use reqwest::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone)]
pub struct EnterpriseHubClient {
    http: reqwest::Client,
}

impl Default for EnterpriseHubClient {
    fn default() -> Self {
        Self::new()
    }
}

impl EnterpriseHubClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()
            .expect("build EnterpriseHubClient reqwest client");
        Self { http }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn hub_base<'a>(&self, config: &'a ServerConfig) -> ApiResult<&'a str> {
        config
            .space_env
            .hub_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/'))
            .ok_or_else(|| {
                ApiError::unavailable(
                    "hub_unreachable_fail_closed",
                    "Enterprise Hub URL is not configured",
                )
            })
    }

    fn apply_internal_headers(
        &self,
        mut req: reqwest::RequestBuilder,
        config: &ServerConfig,
    ) -> reqwest::RequestBuilder {
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.header("x-hub-internal-token", tok);
        }
        if let Some(ent) = config.space_env.enterprise_id.as_deref() {
            req = req.header("x-botseat-enterprise-id", ent);
        }
        if let Some(inst) = config.instance_id.as_deref() {
            req = req.header("x-botseat-instance-id", inst);
        }
        req
    }

    fn apply_member_headers(
        &self,
        mut req: reqwest::RequestBuilder,
        config: &ServerConfig,
        member_id: &str,
    ) -> reqwest::RequestBuilder {
        req = self.apply_internal_headers(req, config);
        req.header("x-botseat-member-id", member_id)
    }

    pub async fn project_action(
        &self,
        config: &ServerConfig,
        bot: &botseat_core::models::Bot,
        project: Uuid,
        body: &Value,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let token = config
            .control_token
            .as_deref()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                ApiError::forbidden("instance_unbound", "Missing bound instance identity")
            })?;
        let req = self
            .apply_member_headers(
                self.http
                    .post(format!("{base}/api/v1/projects/{project}/actions")),
                config,
                &bot.owner_user_id,
            )
            .bearer_auth(token)
            .header("x-botseat-bot-id", bot.id.to_string())
            .header("x-botseat-ownership-epoch", bot.ownership_epoch.to_string())
            .json(body);
        let resp = req.send().await.map_err(|_| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                "Project authorization could not be confirmed",
            )
        })?;
        self.decode_hub_response(resp).await
    }

    async fn decode_hub_response(&self, resp: reqwest::Response) -> ApiResult<Value> {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if status.is_success() {
            if text.trim().is_empty() {
                return Ok(json!({ "ok": true }));
            }
            return serde_json::from_str::<Value>(&text).map_err(|_| {
                ApiError::unavailable("hub_unreachable_fail_closed", "Invalid JSON from Hub")
            });
        }

        let parsed = serde_json::from_str::<Value>(&text).ok();
        let raw_code = parsed
            .as_ref()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("code"))
                    .or_else(|| v.get("code"))
                    .and_then(Value::as_str)
            })
            .unwrap_or(if status.is_server_error() {
                "hub_unreachable_fail_closed"
            } else {
                "hub_request_rejected"
            });
        let code = normalize_enterprise_error_code(raw_code);
        let msg = parsed
            .as_ref()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("Enterprise Hub rejected request")
            .to_owned();

        let axum_status = axum::http::StatusCode::from_u16(status.as_u16())
            .unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
        Err(ApiError::custom(
            axum_status,
            code,
            msg,
            status.is_server_error(),
        ))
    }

    // ========================================================================
    // Handover Authority & Bot Registration (`FP-080`)
    // ========================================================================

    pub async fn register_enterprise_bot(
        &self,
        config: &ServerConfig,
        bot_id: Uuid,
        owner_user_id: &str,
        ownership_epoch: i32,
    ) -> Result<Value, (bool, ApiError)> {
        let base = match self.hub_base(config) {
            Ok(b) => b,
            Err(e) => return Err((true, e)),
        };
        let url = format!("{base}/api/v1/internal/handovers/bots/register");
        let body = json!({
            "botId": bot_id,
            "enterpriseId": config.space_env.enterprise_id,
            "ownerUserId": owner_user_id,
            "ownershipEpoch": ownership_epoch,
            "instanceId": config.instance_id,
        });
        let req = self.apply_internal_headers(self.http.post(&url).json(&body), config);
        let resp = req.send().await.map_err(|e| {
            (
                true,
                ApiError::unavailable(
                    "hub_unreachable_fail_closed",
                    format!("Hub bot registration unreachable: {e}"),
                ),
            )
        })?;
        let is_transient =
            resp.status().is_server_error() || resp.status() == StatusCode::TOO_MANY_REQUESTS;
        self.decode_hub_response(resp)
            .await
            .map_err(|e| (is_transient, e))
    }

    pub async fn fetch_handover_authority(
        &self,
        config: &ServerConfig,
        handover_id: &str,
    ) -> ApiResult<HandoverAuthorityReceipt> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/api/v1/internal/handovers/{handover_id}/authority");
        let req = self.apply_internal_headers(self.http.get(&url), config);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Hub handover authority unreachable: {e}"),
            )
        })?;
        let val = self.decode_hub_response(resp).await?;
        serde_json::from_value(val).map_err(|e| {
            ApiError::unavailable(
                "authority_unverified",
                format!("Invalid Hub authority receipt payload: {e}"),
            )
        })
    }

    pub async fn fetch_authoritative_ownership(
        &self,
        config: &ServerConfig,
        local_bots: &[(Uuid, String, i32, String)],
    ) -> ApiResult<Vec<HubAuthoritativeBotRecord>> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/api/v1/internal/handovers/reconcile-ownership");
        let items: Vec<Value> = local_bots
            .iter()
            .map(|(id, owner, epoch, lc)| {
                json!({
                    "botId": id,
                    "ownerUserId": owner,
                    "ownershipEpoch": epoch,
                    "lifecycle": lc,
                })
            })
            .collect();
        let body = json!({
            "enterpriseId": config.space_env.enterprise_id,
            "instanceId": config.instance_id,
            "bots": items,
        });
        let req = self.apply_internal_headers(self.http.post(&url).json(&body), config);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Hub ownership reconciliation unreachable: {e}"),
            )
        })?;
        let val = self.decode_hub_response(resp).await?;
        let arr = val
            .get("authoritativeBots")
            .or_else(|| val.get("bots"))
            .cloned()
            .unwrap_or_else(|| json!([]));
        serde_json::from_value(arr).map_err(|e| {
            ApiError::unavailable(
                "authority_unverified",
                format!("Invalid Hub ownership reconciliation payload: {e}"),
            )
        })
    }

    // ========================================================================
    // Cross-Employee Collaboration (`FP-079`)
    // ========================================================================

    pub async fn get_collab_json(
        &self,
        config: &ServerConfig,
        member_id: &str,
        path_and_query: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path_and_query.trim_start_matches('/'));
        let req = self.apply_member_headers(self.http.get(&url), config, member_id);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub collab endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    pub async fn post_collab_json(
        &self,
        config: &ServerConfig,
        member_id: &str,
        path: &str,
        body: &Value,
        idempotency_key: Option<&str>,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let mut req = self.apply_member_headers(self.http.post(&url).json(body), config, member_id);
        if let Some(idem) = idempotency_key {
            req = req.header("idempotency-key", idem);
        }
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub collab endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    pub async fn put_collab_json(
        &self,
        config: &ServerConfig,
        member_id: &str,
        path: &str,
        body: &Value,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let req = self.apply_member_headers(self.http.put(&url).json(body), config, member_id);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub collab endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    pub async fn post_revocation_abort_ack(
        &self,
        config: &ServerConfig,
        body: &Value,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/api/v1/collab/revocations/abort-ack");
        let req = self.apply_internal_headers(self.http.post(&url).json(body), config);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub revocation abort-ack unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    // ========================================================================
    // Templates, Skills & Knowledge Files (`FP-081`)
    // ========================================================================

    pub async fn download_knowledge_file(
        &self,
        config: &ServerConfig,
        member_id: &str,
        file_id: &str,
    ) -> ApiResult<(Vec<u8>, Option<String>, Option<String>, Option<String>)> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/api/v1/templates/knowledge-files/{file_id}/download");
        let req = self.apply_member_headers(self.http.get(&url), config, member_id);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable",
                format!("Enterprise Hub knowledge download unreachable: {e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(self.decode_hub_response(resp).await.unwrap_err());
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_disp = resp
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let expected_sha = resp
            .headers()
            .get("x-botseat-content-sha256")
            .or_else(|| resp.headers().get("x-content-sha256"))
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_ascii_lowercase());
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| {
                ApiError::unavailable("hub_unreachable", "Failed reading knowledge stream")
            })?
            .to_vec();
        Ok((bytes, content_type, content_disp, expected_sha))
    }

    pub async fn upload_knowledge_file(
        &self,
        config: &ServerConfig,
        member_id: &str,
        file_name: &str,
        content_type: &str,
        data: Vec<u8>,
        sha256: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/api/v1/templates/knowledge-files");
        let part = reqwest::multipart::Part::bytes(data)
            .file_name(file_name.to_owned())
            .mime_str(content_type)
            .unwrap_or_else(|_| {
                reqwest::multipart::Part::bytes(Vec::new()).file_name(file_name.to_owned())
            });
        let form = reqwest::multipart::Form::new()
            .text("sha256", sha256.to_owned())
            .part("file", part);
        let req =
            self.apply_member_headers(self.http.post(&url).multipart(form), config, member_id);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable",
                format!("Enterprise Hub knowledge upload unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }
}
