//! 5 Web Fetch provider adapters (`builtin`, `exa`, `parallel`, `firecrawl`, `deepseek`)
//! with failover / round_robin scheduling, excerpt/PDF hints, 100k inline truncation, and secret redaction (`FP-063`).

use std::time::Duration;

use botseat_core::inference::sanitize_error_message;
use botseat_core::web_tools::{
    MAX_FETCH_BYTES, MAX_FETCH_INLINE_CHARS, WebScheduleStrategy, truncate_web_content,
    validate_http_url_no_creds,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::web_tools::builtin_fetch::{BuiltinFetchOptions, builtin_web_fetch};

const FETCH_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebFetchResult {
    pub provider: String,
    pub url: String,
    pub title: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WebFetchProviderInput {
    pub provider: String,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WebFetchEndpoints {
    pub exa: String,
    pub parallel: String,
    pub firecrawl: String,
    pub deepseek: String,
    pub builtin_opts: BuiltinFetchOptions,
}

impl Default for WebFetchEndpoints {
    fn default() -> Self {
        Self {
            exa: "https://api.exa.ai/contents".to_owned(),
            parallel: "https://api.parallel.ai/v1/extract".to_owned(),
            firecrawl: "https://api.firecrawl.dev/v2/scrape".to_owned(),
            deepseek: "https://api.deepseek.com/v1/tools/fetch".to_owned(),
            builtin_opts: BuiltinFetchOptions::default(),
        }
    }
}

/// Execute a scheduled fetch plan (`round_robin` tries strictly 1 provider; `failover` tries in order).
pub async fn execute_web_fetch_schedule(
    client: &reqwest::Client,
    strategy: WebScheduleStrategy,
    providers: &[WebFetchProviderInput],
    url: &str,
    endpoints: &WebFetchEndpoints,
) -> Result<WebFetchResult, String> {
    if providers.is_empty() {
        return Err("Web fetch has no configured providers".to_owned());
    }
    let secrets: Vec<&str> = providers
        .iter()
        .filter_map(|p| p.api_key.as_deref())
        .collect();
    let iter_slice = match strategy {
        WebScheduleStrategy::RoundRobin => &providers[..1],
        WebScheduleStrategy::Failover => providers,
    };

    let mut errors = Vec::new();
    for entry in iter_slice {
        match fetch_with_provider(
            client,
            &entry.provider,
            entry.api_key.as_deref(),
            url,
            endpoints,
        )
        .await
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

pub async fn fetch_with_provider(
    client: &reqwest::Client,
    provider: &str,
    api_key: Option<&str>,
    raw_url: &str,
    endpoints: &WebFetchEndpoints,
) -> Result<WebFetchResult, String> {
    let url = validate_http_url_no_creds(raw_url).map_err(|e| e.to_string())?;
    let secrets: Vec<&str> = api_key.into_iter().collect();

    let res = match provider {
        "builtin" => {
            let b = builtin_web_fetch(&url, &endpoints.builtin_opts).await?;
            Ok(WebFetchResult {
                provider: "builtin".to_owned(),
                url: b.final_url,
                title: b.title,
                content: b.content,
                note: None,
            })
        }
        "exa" => {
            let key = api_key.ok_or_else(|| "Exa fetch requires API key".to_owned())?;
            fetch_exa(client, &endpoints.exa, key, &url).await
        }
        "parallel" => {
            let key = api_key.ok_or_else(|| "Parallel fetch requires API key".to_owned())?;
            fetch_parallel(client, &endpoints.parallel, key, &url).await
        }
        "firecrawl" => {
            let key = api_key.ok_or_else(|| "Firecrawl fetch requires API key".to_owned())?;
            fetch_firecrawl(client, &endpoints.firecrawl, key, &url).await
        }
        "deepseek" => {
            let key = api_key.ok_or_else(|| "DeepSeek fetch requires API key".to_owned())?;
            fetch_deepseek(client, &endpoints.deepseek, key, &url).await
        }
        other => Err(format!("Unknown fetch provider '{other}'")),
    }
    .map_err(|e| sanitize_error_message(&e, &secrets))?;

    Ok(WebFetchResult {
        content: truncate_web_content(&res.content, MAX_FETCH_INLINE_CHARS),
        ..res
    })
}

async fn fetch_exa(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    url: &str,
) -> Result<WebFetchResult, String> {
    let body = json!({
        "urls": [url],
        "text": true,
        "maxAgeHours": 1,
        "livecrawlTimeout": 15000,
    });
    let resp = client
        .post(endpoint)
        .header("x-api-key", api_key)
        .json(&body)
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Exa fetch error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Exa fetch HTTP {}", resp.status().as_u16()));
    }
    let val = read_bounded_json(resp).await?;
    let first = val
        .get("results")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| "Exa fetch returned no results".to_owned())?;
    let text = first
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let note = if text.chars().count() == 1000 {
        Some(
            "Exa returned an exact 1,000-character excerpt; consider using the browser tool for full page content."
                .to_owned(),
        )
    } else {
        None
    };
    Ok(WebFetchResult {
        provider: "exa".to_owned(),
        url: url.to_owned(),
        title: first
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        content: text,
        note,
    })
}

async fn fetch_parallel(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    url: &str,
) -> Result<WebFetchResult, String> {
    let body = json!({
        "urls": [url],
        "advanced_settings": {
            "full_content": true,
            "fetch_policy": { "max_age_seconds": 600, "timeout_seconds": 30 }
        }
    });
    let resp = client
        .post(endpoint)
        .header("x-api-key", api_key)
        .json(&body)
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Parallel extract error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Parallel extract HTTP {}", resp.status().as_u16()));
    }
    let val = read_bounded_json(resp).await?;
    let first = val
        .get("results")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| "Parallel extract returned no results".to_owned())?;
    Ok(WebFetchResult {
        provider: "parallel".to_owned(),
        url: url.to_owned(),
        title: first
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        content: first
            .get("full_content")
            .or_else(|| first.get("content"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        note: None,
    })
}

async fn fetch_firecrawl(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    url: &str,
) -> Result<WebFetchResult, String> {
    let body = json!({
        "url": url,
        "formats": ["markdown"],
        "onlyMainContent": true,
        "maxAge": 0,
        "timeout": 45000,
        "skipTlsVerification": false,
    });
    let resp = client
        .post(endpoint)
        .bearer_auth(api_key)
        .json(&body)
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("Firecrawl scrape error: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if status == 403
            && text
                .to_ascii_lowercase()
                .contains("do not support this site")
        {
            return Err("Firecrawl does not support scraping this site (403)".to_owned());
        }
        return Err(format!("Firecrawl scrape HTTP {status}: {text}"));
    }
    let val = read_bounded_json(resp).await?;
    let data = val.get("data").unwrap_or(&val);
    let md = data
        .get("markdown")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let title = data
        .get("metadata")
        .and_then(|m| m.get("title"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let note = data
        .get("metadata")
        .and_then(|m| m.get("numPages"))
        .and_then(Value::as_u64)
        .map(|pages| format!("PDF document has {pages} total pages."));
    Ok(WebFetchResult {
        provider: "firecrawl".to_owned(),
        url: url.to_owned(),
        title,
        content: md,
        note,
    })
}

async fn fetch_deepseek(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    url: &str,
) -> Result<WebFetchResult, String> {
    let resp = client
        .post(endpoint)
        .bearer_auth(api_key)
        .json(&json!({ "url": url }))
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("DeepSeek fetch error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("DeepSeek fetch HTTP {}", resp.status().as_u16()));
    }
    let val = read_bounded_json(resp).await?;
    Ok(WebFetchResult {
        provider: "deepseek".to_owned(),
        url: url.to_owned(),
        title: val
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        content: val
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        note: None,
    })
}

async fn read_bounded_json(resp: reqwest::Response) -> Result<Value, String> {
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Fetch read error: {e}"))?;
        if out.len().saturating_add(chunk.len()) > MAX_FETCH_BYTES {
            return Err("Fetch response exceeded 20 MiB limit".to_owned());
        }
        out.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&out).map_err(|e| format!("Invalid fetch JSON: {e}"))
}
