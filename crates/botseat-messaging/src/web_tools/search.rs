//! 7 Web Search provider adapters (`exa`, `brave`, `parallel`, `firecrawl`, `bing-serpapi`,
//! `perplexity`, `deepseek`) with failover/round_robin execution, Exa 503 retry, result
//! normalization (`<= 10` credential-free HTTP(S) items), and strict secret redaction (`FP-063`).

use std::collections::HashSet;
use std::time::Duration;

use botseat_core::inference::sanitize_error_message;
use botseat_core::web_tools::{
    MAX_SEARCH_DESC_CHARS, MAX_SEARCH_RESPONSE_BYTES, MAX_SEARCH_RESULTS, MAX_SEARCH_TITLE_CHARS,
    WebScheduleStrategy, validate_http_url_no_creds, validate_search_query,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SEARCH_TIMEOUT_SECS: u64 = 30;
const EXA_MAX_503_RETRIES: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchItem {
    pub title: String,
    pub url: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchResult {
    pub provider: String,
    pub query: String,
    pub results: Vec<WebSearchItem>,
}

#[derive(Debug, Clone)]
pub struct WebSearchProviderInput {
    pub provider: String,
    pub api_key: String,
}

/// Optional endpoint overrides (used by tests to point providers at local Mock HTTP servers).
#[derive(Debug, Clone)]
pub struct WebSearchEndpoints {
    pub exa: String,
    pub brave: String,
    pub parallel: String,
    pub firecrawl: String,
    pub bing_serpapi: String,
    pub perplexity: String,
    pub deepseek: String,
}

impl Default for WebSearchEndpoints {
    fn default() -> Self {
        Self {
            exa: "https://api.exa.ai/search".to_owned(),
            brave: "https://api.search.brave.com/res/v1/web/search".to_owned(),
            parallel: "https://api.parallel.ai/v1/search".to_owned(),
            firecrawl: "https://api.firecrawl.dev/v2/search".to_owned(),
            bing_serpapi: "https://serpapi.com/search.json".to_owned(),
            perplexity: "https://api.perplexity.ai/search".to_owned(),
            deepseek: "https://api.deepseek.com/v1/tools/search".to_owned(),
        }
    }
}

/// Execute a scheduled search plan:
/// - `RoundRobin`: tries strictly the 1 selected provider with NO implicit same-request fallback.
/// - `Failover`: tries providers in exact configured order, returning sanitized summaries if all fail.
pub async fn execute_web_search_schedule(
    client: &reqwest::Client,
    strategy: WebScheduleStrategy,
    providers: &[WebSearchProviderInput],
    query: &str,
    endpoints: &WebSearchEndpoints,
) -> Result<WebSearchResult, String> {
    if providers.is_empty() {
        return Err("Web search is disabled or has no configured providers".to_owned());
    }
    let secrets: Vec<&str> = providers.iter().map(|p| p.api_key.as_str()).collect();
    let mut errors = Vec::new();

    let iter_slice = match strategy {
        WebScheduleStrategy::RoundRobin => &providers[..1],
        WebScheduleStrategy::Failover => providers,
    };

    for entry in iter_slice {
        match search_with_provider(client, &entry.provider, &entry.api_key, query, endpoints).await
        {
            Ok(res) => return Ok(res),
            Err(err) => {
                let safe = sanitize_error_message(&err, &secrets);
                errors.push(format!("{}: {}", entry.provider, safe));
            }
        }
    }

    Err(format!("web_provider_all_failed: {}", errors.join("; ")))
}

/// Invoke a single web search provider adapter.
pub async fn search_with_provider(
    client: &reqwest::Client,
    provider: &str,
    api_key: &str,
    raw_query: &str,
    endpoints: &WebSearchEndpoints,
) -> Result<WebSearchResult, String> {
    let query = validate_search_query(raw_query, Some(provider)).map_err(|e| e.to_string())?;
    let secrets = [api_key];

    let raw_items = match provider {
        "exa" => search_exa(client, &endpoints.exa, api_key, &query).await,
        "brave" => search_brave(client, &endpoints.brave, api_key, &query).await,
        "parallel" => search_parallel(client, &endpoints.parallel, api_key, &query).await,
        "firecrawl" => search_firecrawl(client, &endpoints.firecrawl, api_key, &query).await,
        "bing-serpapi" => {
            search_bing_serpapi(client, &endpoints.bing_serpapi, api_key, &query).await
        }
        "perplexity" => search_perplexity(client, &endpoints.perplexity, api_key, &query).await,
        "deepseek" => search_deepseek(client, &endpoints.deepseek, api_key, &query).await,
        other => Err(format!("Unknown search provider '{other}'")),
    }
    .map_err(|e| sanitize_error_message(&e, &secrets))?;

    Ok(WebSearchResult {
        provider: provider.to_owned(),
        query,
        results: normalize_and_dedup_results(raw_items),
    })
}

async fn search_exa(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let body = json!({
        "query": query,
        "type": "auto",
        "numResults": MAX_SEARCH_RESULTS,
        "contents": { "highlights": true },
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(SEARCH_TIMEOUT_SECS);

    for attempt in 0..=EXA_MAX_503_RETRIES {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("Exa search timed out".to_owned());
        }
        let resp = client
            .post(url)
            .header("x-api-key", api_key)
            .json(&body)
            .timeout(remaining)
            .send()
            .await
            .map_err(|e| format!("Exa request error: {e}"))?;

        if resp.status().as_u16() == 503 && attempt < EXA_MAX_503_RETRIES {
            let backoff = Duration::from_millis(250 * (1u64 << attempt));
            if tokio::time::Instant::now() + backoff < deadline {
                tokio::time::sleep(backoff).await;
                continue;
            }
        }

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
            return Err(format!("Exa HTTP {status}: {text}"));
        }

        let val = read_bounded_json(resp).await?;
        let arr = val
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        return Ok(arr
            .into_iter()
            .map(|r| {
                let desc = r
                    .get("highlights")
                    .and_then(Value::as_array)
                    .map(|hs| {
                        hs.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .filter(|s| !s.is_empty())
                    .or_else(|| r.get("text").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_default();
                WebSearchItem {
                    title: r
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    url: r
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    description: desc,
                    published_date: r
                        .get("publishedDate")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                }
            })
            .collect());
    }

    Err("Exa search retries exhausted".to_owned())
}

async fn search_brave(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let resp = client
        .get(url)
        .header("x-subscription-token", api_key)
        .query(&[("q", query), ("count", "10"), ("text_decorations", "false")])
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Brave request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
        if status == 422
            && (text.contains("SUBSCRIPTION_TOKEN_INVALID") || text.contains("VALIDATION"))
        {
            return Err("Brave API key invalid (422 SUBSCRIPTION_TOKEN_INVALID)".to_owned());
        }
        return Err(format!("Brave HTTP {status}: {text}"));
    }

    let val = read_bounded_json(resp).await?;
    let arr = val
        .get("web")
        .and_then(|w| w.get("results"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .map(|r| WebSearchItem {
            title: r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: r
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: r
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            published_date: r.get("age").and_then(Value::as_str).map(str::to_owned),
        })
        .collect())
}

async fn search_parallel(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let objective: String = query.chars().take(5_000).collect();
    let short_q: String = query.chars().take(200).collect();
    let body = json!({
        "objective": objective,
        "search_queries": [short_q],
        "mode": "fast",
        "advanced_settings": {
            "max_results": MAX_SEARCH_RESULTS,
            "excerpt_settings": { "max_chars_per_result": 1000 }
        }
    });
    let resp = client
        .post(url)
        .header("x-api-key", api_key)
        .json(&body)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Parallel request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
        return Err(format!("Parallel HTTP {status}: {text}"));
    }

    let val = read_bounded_json(resp).await?;
    let arr = val
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .map(|r| {
            let desc = r
                .get("excerpts")
                .and_then(Value::as_array)
                .map(|ex| {
                    ex.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            WebSearchItem {
                title: r
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                url: r
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                description: desc,
                published_date: r
                    .get("publish_date")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        })
        .collect())
}

async fn search_firecrawl(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let body = json!({
        "query": query,
        "limit": MAX_SEARCH_RESULTS,
        "highlights": true,
    });
    let resp = client
        .post(url)
        .bearer_auth(api_key)
        .json(&body)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Firecrawl request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
        return Err(format!("Firecrawl HTTP {status}: {text}"));
    }

    let val = read_bounded_json(resp).await?;
    if val.get("success").and_then(Value::as_bool) == Some(false) {
        let err_msg = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Firecrawl returned success=false");
        return Err(err_msg.to_owned());
    }
    let arr = val
        .get("data")
        .and_then(|d| {
            d.as_array()
                .or_else(|| d.get("web").and_then(Value::as_array))
        })
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .map(|r| WebSearchItem {
            title: r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: r
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: r
                .get("description")
                .or_else(|| r.get("markdown"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            published_date: None,
        })
        .collect())
}

async fn search_bing_serpapi(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let resp = client
        .get(url)
        .query(&[("engine", "bing"), ("q", query), ("api_key", api_key)])
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Bing/SerpApi request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
        return Err(format!("Bing/SerpApi HTTP {status}: {text}"));
    }

    let val = read_bounded_json(resp).await?;
    if let Some(err_str) = val.get("error").and_then(Value::as_str) {
        // Spec 008 §3.1: 200 with "hasn't returned any results" is empty results, NOT an error!
        if err_str
            .to_ascii_lowercase()
            .contains("hasn't returned any results")
        {
            return Ok(Vec::new());
        }
        return Err(format!("Bing/SerpApi error: {err_str}"));
    }

    let arr = val
        .get("organic_results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .map(|r| WebSearchItem {
            title: r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: r
                .get("link")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: r
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            published_date: r.get("date").and_then(Value::as_str).map(str::to_owned),
        })
        .collect())
}

async fn search_perplexity(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let body = json!({
        "query": query,
        "max_results": MAX_SEARCH_RESULTS,
        "search_type": "fast",
        "search_context_size": "low",
    });
    let resp = client
        .post(url)
        .bearer_auth(api_key)
        .json(&body)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Perplexity request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
        return Err(format!("Perplexity HTTP {status}: {text}"));
    }

    let val = read_bounded_json(resp).await?;
    let arr = val
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .map(|r| WebSearchItem {
            title: r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: r
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: r
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            published_date: r.get("date").and_then(Value::as_str).map(str::to_owned),
        })
        .collect())
}

async fn search_deepseek(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    query: &str,
) -> Result<Vec<WebSearchItem>, String> {
    let body = json!({
        "query": query,
        "count": MAX_SEARCH_RESULTS,
        "need_content": true,
    });
    let resp = client
        .post(url)
        .bearer_auth(api_key)
        .json(&body)
        .timeout(Duration::from_secs(SEARCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("DeepSeek search request error: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = read_bounded_text(resp, 4096).await.unwrap_or_default();
        return Err(format!("DeepSeek search HTTP {status}: {text}"));
    }

    let val = read_bounded_json(resp).await?;
    let arr = val
        .get("results")
        .or_else(|| val.get("data"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .into_iter()
        .map(|r| {
            let desc = r
                .get("summary")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    r.get("snippet")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                })
                .or_else(|| r.get("content").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned();
            WebSearchItem {
                title: r
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                url: r
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                description: desc,
                published_date: r.get("date").and_then(Value::as_str).map(str::to_owned),
            }
        })
        .collect())
}

fn normalize_and_dedup_results(raw: Vec<WebSearchItem>) -> Vec<WebSearchItem> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let Ok(clean_url) = validate_http_url_no_creds(&item.url) else {
            continue;
        };
        if !seen.insert(clean_url.clone()) {
            continue;
        }
        out.push(WebSearchItem {
            title: truncate_chars(item.title.trim(), MAX_SEARCH_TITLE_CHARS),
            url: clean_url,
            description: truncate_chars(item.description.trim(), MAX_SEARCH_DESC_CHARS),
            published_date: item.published_date,
        });
        if out.len() >= MAX_SEARCH_RESULTS {
            break;
        }
    }
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

async fn read_bounded_json(resp: reqwest::Response) -> Result<Value, String> {
    let bytes = read_bounded_bytes(resp, MAX_SEARCH_RESPONSE_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|e| format!("Invalid search response JSON: {e}"))
}

async fn read_bounded_text(resp: reqwest::Response, max_bytes: usize) -> Result<String, String> {
    let bytes = read_bounded_bytes(resp, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn read_bounded_bytes(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Stream read error: {e}"))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("Search response exceeded {max_bytes} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}
