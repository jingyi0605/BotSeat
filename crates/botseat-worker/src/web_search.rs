//! Production `WebSearchProvider` backed by PG17 `ModelSettingsRepo` web provider schedules
//! (personal space) or the Enterprise Hub proxy endpoint (enterprise space).

use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::web_tools::WebToolKind;
use botseat_db::ModelSettingsRepo;
use botseat_messaging::web_tools::{
    WebSearchEndpoints, WebSearchProviderInput, execute_web_search_schedule,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::agent_loop::WebSearchProvider;

/// Worker-side production `WebSearchProvider` wiring `NativeAgentLoop`'s `WebSearch` tool
/// to configured search providers (`exa`, `brave`, `parallel`, `firecrawl`, `bing-serpapi`,
/// `perplexity`, `deepseek`) or Enterprise Hub proxy.
pub struct DbWebSearchProvider {
    pool: PgPool,
    auth_secret: Vec<u8>,
    is_enterprise: bool,
    internal_server_url: Option<String>,
    control_token: Option<String>,
    enterprise_owner_user_id: Option<String>,
    http: reqwest::Client,
}

impl DbWebSearchProvider {
    pub fn new(
        pool: PgPool,
        auth_secret: Vec<u8>,
        is_enterprise: bool,
        internal_server_url: Option<String>,
        control_token: Option<String>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(35))
            .user_agent("BotSeat-Worker/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            pool,
            auth_secret,
            is_enterprise,
            internal_server_url,
            control_token,
            enterprise_owner_user_id: None,
            http,
        }
    }

    pub fn with_enterprise_owner_user_id(mut self, owner_user_id: Option<String>) -> Self {
        self.enterprise_owner_user_id = owner_user_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self
    }

    async fn resolve_enterprise_member_id(&self) -> Option<String> {
        if let Some(uid) = self
            .enterprise_owner_user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(uid.to_owned());
        }
        sqlx::query_scalar::<_, String>(
            "SELECT owner_user_id FROM bots WHERE space_type = 'enterprise' AND archived_at IS NULL ORDER BY updated_at DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    }
}

#[async_trait]
impl WebSearchProvider for DbWebSearchProvider {
    async fn search(&self, query: &str, max_results: usize) -> Result<String, CoreError> {
        if self.is_enterprise {
            let Some(base) = self
                .internal_server_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(CoreError::unavailable(
                    "not_configured",
                    "Enterprise internal server URL is not configured for WebSearch",
                ));
            };
            let url = format!(
                "{}/api/internal/web-providers/hub-proxy/search",
                base.trim_end_matches('/')
            );
            let member_id = self.resolve_enterprise_member_id().await;
            let mut body = json!({
                "query": query,
                "maxResults": max_results,
            });
            if let (Some(obj), Some(uid)) = (body.as_object_mut(), member_id.as_deref()) {
                obj.insert("memberId".to_owned(), json!(uid));
            }
            let mut req = self.http.post(&url).json(&body);
            if let Some(uid) = member_id.as_deref() {
                req = req.header("x-botseat-member-id", uid);
            }
            if let Some(tok) = self
                .control_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                req = req.bearer_auth(tok);
            }
            let resp = req.send().await.map_err(|e| {
                CoreError::unavailable(
                    "web_search_proxy_failed",
                    format!("Enterprise WebSearch proxy request failed: {e}"),
                )
            })?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(CoreError::unavailable(
                    "web_search_proxy_error",
                    format!(
                        "Enterprise WebSearch proxy returned HTTP {}: {}",
                        status.as_u16(),
                        text
                    ),
                ));
            }
            return Ok(text);
        }

        let repo = ModelSettingsRepo::new(self.pool.clone());
        let plan = repo
            .acquire_web_runtime_plan(WebToolKind::Search, &self.auth_secret)
            .await
            .map_err(|e| e.to_core_error())?;

        let providers: Vec<WebSearchProviderInput> = plan
            .providers
            .into_iter()
            .filter_map(|p| {
                p.api_key
                    .filter(|k| !k.trim().is_empty())
                    .map(|api_key| WebSearchProviderInput {
                        provider: p.provider,
                        api_key,
                    })
            })
            .collect();

        if providers.is_empty() {
            return Err(CoreError::unavailable(
                "not_configured",
                "No web search provider with an API key is configured in server settings",
            ));
        }

        let mut res = execute_web_search_schedule(
            &self.http,
            plan.strategy,
            &providers,
            query,
            &WebSearchEndpoints::default(),
        )
        .await
        .map_err(|e| CoreError::unavailable("web_search_failed", e))?;

        res.results.truncate(max_results.clamp(1, 20));
        let val: Value = serde_json::to_value(&res).unwrap_or_else(|_| json!({}));
        Ok(val.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn enterprise_web_search_forwards_member_id_header_and_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.expect("read");
            let req_text = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\n\r\n{\"ok\":true}";
            stream.write_all(resp.as_bytes()).await.expect("write");
            req_text
        });

        let pool = PgPool::connect_lazy("postgres://127.0.0.1:1/unused").expect("lazy pool");
        let member_uuid = "11111111-2222-3333-4444-555555555555";
        let provider = DbWebSearchProvider::new(
            pool,
            b"secret".to_vec(),
            true,
            Some(format!("http://{addr}")),
            Some("ctrl-tok".to_owned()),
        )
        .with_enterprise_owner_user_id(Some(member_uuid.to_owned()));

        let out = provider
            .search("latest news", 10)
            .await
            .expect("search should succeed");
        assert_eq!(out, "{\"ok\":true}");

        let captured = server.await.expect("server join");
        let lower = captured.to_ascii_lowercase();
        assert!(
            lower.contains("post /api/internal/web-providers/hub-proxy/search"),
            "unexpected path: {captured}"
        );
        assert!(
            lower.contains(&format!("x-botseat-member-id: {member_uuid}")),
            "missing x-botseat-member-id header: {captured}"
        );
        assert!(
            lower.contains("authorization: bearer ctrl-tok"),
            "missing control token auth: {captured}"
        );
        assert!(
            captured.contains(&format!("\"memberId\":\"{member_uuid}\"")),
            "missing memberId body field: {captured}"
        );
    }
}
