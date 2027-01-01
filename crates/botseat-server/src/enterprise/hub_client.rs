//! Unified canonical BotSeat Hub HTTP client for Spec 011 (`FP-077` .. `FP-082`).
//!
//! Strictly uses canonical `x-botseat-*` and `x-hub-internal-token` headers.
//! Zero legacy `OUTCOMEGO_*` / `x-outcomego-*` headers or fallback profiles.

use std::time::Duration;

use botseat_core::enterprise::HandoverAuthorityReceipt;
use botseat_core::normalize_enterprise_error_code;
use botseat_db::HubAuthoritativeBotRecord;
use botseat_hub_protocol::headers::{
    HEADER_BOT_ID, HEADER_ENTERPRISE_ID, HEADER_FILE_NAME, HEADER_HUB_INTERNAL_TOKEN,
    HEADER_INSTANCE_ID, HEADER_MEMBER_ID,
};
use botseat_hub_protocol::paths::hub as hub_paths;
use botseat_hub_protocol::project::ReportPrimaryBotRequest;
use reqwest::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone)]
pub struct EnterpriseHubClient {
    http: reqwest::Client,
    stream_http: reqwest::Client,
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
        let stream_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("build EnterpriseHubClient streaming reqwest client");
        Self { http, stream_http }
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

    fn apply_primary_bot_headers(
        &self,
        mut req: reqwest::RequestBuilder,
        config: &ServerConfig,
        member_id: &str,
        bot_id: &str,
    ) -> ApiResult<reqwest::RequestBuilder> {
        let instance_id = config
            .instance_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::unavailable(
                    "hub_unreachable_fail_closed",
                    "Enterprise instanceId is not configured",
                )
            })?;
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.header(HEADER_HUB_INTERNAL_TOKEN, tok);
        }
        if let Some(ent) = config.space_env.enterprise_id.as_deref() {
            req = req.header(HEADER_ENTERPRISE_ID, ent);
        }
        req = req.header(HEADER_MEMBER_ID, member_id);
        req = req.header(HEADER_INSTANCE_ID, instance_id);
        req = req.header(HEADER_BOT_ID, bot_id);
        Ok(req)
    }

    // ========================================================================
    // Project Space Primary-Bot Collaboration (`Hub Spec 014`)
    // ========================================================================

    /// `GET` a Hub project-space endpoint, forwarding the user's enterprise session Bearer when
    /// available and otherwise using instance internal + member headers.
    pub async fn get_project_json(
        &self,
        config: &ServerConfig,
        member_id: &str,
        user_bearer: Option<&str>,
        path_and_query: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path_and_query.trim_start_matches('/'));
        let req = match user_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tok) => self.http.get(&url).bearer_auth(tok),
            None => self.apply_member_headers(self.http.get(&url), config, member_id),
        };
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// `POST` to a Hub project-space endpoint using the user's enterprise session Bearer when
    /// provided (required by Hub for human posts & owner reviews), or falling back to instance
    /// internal + member headers when `require_user_session` is `false` (e.g., seat authorization).
    #[allow(clippy::too_many_arguments)]
    pub async fn post_project_json_with_session(
        &self,
        config: &ServerConfig,
        member_id: &str,
        user_bearer: Option<&str>,
        require_user_session: bool,
        path: &str,
        body: &Value,
        idempotency_key: Option<&str>,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let mut req = match user_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tok) => self.http.post(&url).bearer_auth(tok).json(body),
            None if require_user_session => {
                return Err(ApiError::unauthorized(
                    "enterprise_session_required",
                    "User enterprise session Bearer token is required to post as a human participant in a project space",
                ));
            }
            None => self.apply_member_headers(self.http.post(&url).json(body), config, member_id),
        };
        if let Some(idem) = idempotency_key {
            req = req.header("idempotency-key", idem);
        }
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// `GET` a Hub project-space endpoint authenticated as the instance's primary bot.
    pub async fn get_project_json_as_primary_bot(
        &self,
        config: &ServerConfig,
        member_id: &str,
        bot_id: &str,
        path_and_query: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path_and_query.trim_start_matches('/'));
        let req = self.apply_primary_bot_headers(self.http.get(&url), config, member_id, bot_id)?;
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// `POST` to a Hub project-space endpoint authenticated strictly as `PRIMARY_BOT`
    /// (`x-hub-internal-token`, `x-botseat-enterprise-id`, `x-botseat-member-id`,
    /// `x-botseat-instance-id`, `x-botseat-bot-id`).
    pub async fn post_project_json_as_primary_bot(
        &self,
        config: &ServerConfig,
        member_id: &str,
        bot_id: &str,
        path: &str,
        body: &Value,
        idempotency_key: Option<&str>,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let mut req = self.apply_primary_bot_headers(
            self.http.post(&url).json(body),
            config,
            member_id,
            bot_id,
        )?;
        if let Some(idem) = idempotency_key {
            req = req.header("idempotency-key", idem);
        }
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// Report this instance's current primary bot to Hub `PUT /api/v1/internal/instances/{instanceId}/primary-bot`.
    pub async fn put_report_primary_bot(
        &self,
        config: &ServerConfig,
        instance_id: &str,
        body: &ReportPrimaryBotRequest,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let path = hub_paths::internal_instance_primary_bot(instance_id);
        let url = format!("{base}{path}");
        let req = self.apply_internal_headers(self.http.put(&url).json(body), config);
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub primary-bot report unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    // ========================================================================
    // Project Space Knowledge Base & Schedule Registry (`Hub Spec 015`)
    // ========================================================================

    /// `PUT` to a Hub project-space endpoint, forwarding user session Bearer when available
    /// and falling back to instance internal + member headers otherwise.
    pub async fn put_project_json(
        &self,
        config: &ServerConfig,
        member_id: &str,
        user_bearer: Option<&str>,
        path: &str,
        body: &Value,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let req = match user_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tok) => self.http.put(&url).bearer_auth(tok).json(body),
            None => self.apply_member_headers(self.http.put(&url).json(body), config, member_id),
        };
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// `DELETE` a Hub project-space endpoint, forwarding user session Bearer when available
    /// and falling back to instance internal + member headers otherwise.
    pub async fn delete_project_json(
        &self,
        config: &ServerConfig,
        member_id: &str,
        user_bearer: Option<&str>,
        path: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let req = match user_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tok) => self.http.delete(&url).bearer_auth(tok),
            None => self.apply_member_headers(self.http.delete(&url), config, member_id),
        };
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// `PUT` to a Hub project-space endpoint authenticated as `PRIMARY_BOT`.
    pub async fn put_project_json_as_primary_bot(
        &self,
        config: &ServerConfig,
        member_id: &str,
        bot_id: &str,
        path: &str,
        body: &Value,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let req = self.apply_primary_bot_headers(
            self.http.put(&url).json(body),
            config,
            member_id,
            bot_id,
        )?;
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// `DELETE` a Hub project-space endpoint authenticated as `PRIMARY_BOT`.
    pub async fn delete_project_json_as_primary_bot(
        &self,
        config: &ServerConfig,
        member_id: &str,
        bot_id: &str,
        path: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let req =
            self.apply_primary_bot_headers(self.http.delete(&url), config, member_id, bot_id)?;
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project endpoint unreachable: {e}"),
            )
        })?;
        self.decode_hub_response(resp).await
    }

    /// Stream raw upload body directly to Hub `POST /api/v1/projects/{id}/knowledge` without
    /// buffering to disk or RAM. Returns `(axum::http::StatusCode, Value)` on success.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_project_knowledge_stream(
        &self,
        config: &ServerConfig,
        member_id: &str,
        user_bearer: Option<&str>,
        path: &str,
        file_name_header: &str,
        content_type: Option<&str>,
        content_length: Option<&str>,
        body: axum::body::Body,
    ) -> ApiResult<(axum::http::StatusCode, Value)> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path.trim_start_matches('/'));
        let stream = body.into_data_stream();
        let req_body = reqwest::Body::wrap_stream(stream);
        let mut req = match user_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tok) => self.stream_http.post(&url).bearer_auth(tok),
            None => self.apply_member_headers(self.stream_http.post(&url), config, member_id),
        };
        req = req.header(HEADER_FILE_NAME, file_name_header);
        if let Some(ct) = content_type.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header(reqwest::header::CONTENT_TYPE, ct);
        }
        if let Some(cl) = content_length.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header(reqwest::header::CONTENT_LENGTH, cl);
        }
        let resp = req.body(req_body).send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project knowledge upload unreachable: {e}"),
            )
        })?;
        let status = axum::http::StatusCode::from_u16(resp.status().as_u16())
            .unwrap_or(axum::http::StatusCode::OK);
        let val = self.decode_hub_response(resp).await?;
        Ok((status, val))
    }

    /// Stream response from Hub `GET /api/v1/projects/{id}/knowledge/{itemId}/content`
    /// (`?mode=binary|text`), returning the raw `reqwest::Response` on 2xx for zero-copy proxy
    /// streaming or decoding Hub errors into `ApiError` on non-2xx.
    pub async fn stream_project_knowledge_content(
        &self,
        config: &ServerConfig,
        member_id: &str,
        user_bearer: Option<&str>,
        path_and_query: &str,
        range_header: Option<&str>,
    ) -> ApiResult<reqwest::Response> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path_and_query.trim_start_matches('/'));
        let mut req = match user_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tok) => self.stream_http.get(&url).bearer_auth(tok),
            None => self.apply_member_headers(self.stream_http.get(&url), config, member_id),
        };
        if let Some(range) = range_header.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header(reqwest::header::RANGE, range);
        }
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project knowledge content unreachable: {e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(self.decode_hub_response(resp).await.unwrap_err());
        }
        Ok(resp)
    }

    /// Download raw bytes of a project knowledge item authenticated as `PRIMARY_BOT`
    /// (used by `ProjectSpaceReadKnowledge` for binary / `saveToWorkspace = true`).
    pub async fn download_project_knowledge_as_primary_bot(
        &self,
        config: &ServerConfig,
        member_id: &str,
        bot_id: &str,
        path_and_query: &str,
    ) -> ApiResult<(Vec<u8>, Option<String>, Option<String>, Option<String>)> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/{}", path_and_query.trim_start_matches('/'));
        let req =
            self.apply_primary_bot_headers(self.stream_http.get(&url), config, member_id, bot_id)?;
        let resp = req.send().await.map_err(|e| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                format!("Enterprise Hub project knowledge content unreachable: {e}"),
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
        let file_name_hdr = resp
            .headers()
            .get(HEADER_FILE_NAME)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| {
                ApiError::unavailable(
                    "hub_unreachable_fail_closed",
                    format!("Failed reading project knowledge stream from Hub: {e}"),
                )
            })?
            .to_vec();
        Ok((bytes, content_type, content_disp, file_name_hdr))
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

    /// Ask Enterprise Hub to wake this instance's companion cloud computer (`botseat-computer`)
    /// if it was independently hibernated while the employee worker stayed running.
    pub async fn ensure_computer_awake(
        &self,
        config: &ServerConfig,
        member_id: Option<&str>,
        trigger: &str,
    ) -> ApiResult<Value> {
        let base = self.hub_base(config)?;
        let url = format!("{base}/api/v1/internal/instances/computer/ensure-awake");
        let body = json!({
            "enterpriseId": config.space_env.enterprise_id,
            "memberId": member_id,
            "instanceId": config.instance_id,
            "trigger": trigger,
        });
        let req = match member_id.filter(|s| !s.trim().is_empty()) {
            Some(mid) => self.apply_member_headers(self.http.post(&url), config, mid),
            None => self.apply_internal_headers(self.http.post(&url), config),
        };
        let resp = req
            .timeout(Duration::from_secs(90))
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                ApiError::unavailable(
                    "hub_unreachable",
                    format!("Enterprise Hub computer wake request failed: {e}"),
                )
            })?;
        self.decode_hub_response(resp).await
    }

    /// Notify Enterprise Hub of active cloud computer usage so idle computer auto-sleep resets.
    pub async fn report_computer_activity(&self, config: &ServerConfig, member_id: Option<&str>) {
        let Ok(base) = self.hub_base(config) else {
            return;
        };
        let url = format!("{base}/api/v1/internal/instances/computer/activity");
        let body = json!({
            "enterpriseId": config.space_env.enterprise_id,
            "memberId": member_id,
            "instanceId": config.instance_id,
        });
        let req = match member_id.filter(|s| !s.trim().is_empty()) {
            Some(mid) => self.apply_member_headers(self.http.post(&url), config, mid),
            None => self.apply_internal_headers(self.http.post(&url), config),
        };
        let _ = req.timeout(Duration::from_secs(3)).json(&body).send().await;
    }
}
