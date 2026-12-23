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
            http,
        }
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
            let mut req = self.http.post(&url).json(&json!({
                "query": query,
                "maxResults": max_results,
            }));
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
