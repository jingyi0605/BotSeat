//! Anti-SSRF / DNS-Rebinding `builtin` web fetcher (`FP-063`).
//!
//! Security & reliability invariants:
//! - Validates URL `<= 8,000` chars, HTTP(S) only, no embedded credentials.
//! - Resolves DNS BEFORE every redirect hop (up to 8 hops), verifies ALL returned IPs are
//!   globally routable public unicast addresses (`is_public_unicast_ip`), and pins the
//!   validated `SocketAddr` via `reqwest::ClientBuilder::resolve_to_addrs`.
//! - 20s per-hop timeout, 60s total timeout, 20 MiB raw + decompressed cap.
//! - Supports gzip/deflate decompression, `<meta http-equiv="refresh">`, honest UA first with
//!   1x browser UA retry on 401/403/406/429/503/thin/challenge pages.
//! - HTML -> Markdown preserving tables & JSON-LD, degrading to plain text above 50,000 elements.
//! - PDF extraction via low-privilege `pdftotext` subprocess (30s / 20 MiB cap).
//! - Final inline truncation at 100,000 characters.

use std::io::Read;
use std::net::SocketAddr;
use std::process::Stdio;
use std::time::Duration;

use botseat_core::web_tools::{
    MAX_FETCH_BYTES, MAX_FETCH_INLINE_CHARS, MAX_FETCH_REDIRECTS, MAX_HTML_DOM_ELEMENTS,
    is_public_unicast_ip, truncate_web_content, validate_http_url_no_creds,
};
use flate2::read::{DeflateDecoder, GzDecoder};
use futures_util::StreamExt;
use regex::Regex;
use reqwest::header::{
    ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, LOCATION, USER_AGENT,
};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use url::Url;

const HONEST_UA: &str = "BotSeat-WebFetch/1.0 (+https://botseat.ai)";
const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const PER_HOP_TIMEOUT_SECS: u64 = 20;
const TOTAL_TIMEOUT_SECS: u64 = 60;
const PDF_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, Clone)]
pub struct BuiltinFetchOptions {
    /// Strictly `false` in production; set `true` ONLY in local mock tests that bind `127.0.0.1`.
    pub allow_loopback_for_tests: bool,
    pub max_inline_chars: usize,
}

impl Default for BuiltinFetchOptions {
    fn default() -> Self {
        Self {
            allow_loopback_for_tests: false,
            max_inline_chars: MAX_FETCH_INLINE_CHARS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinFetchResult {
    pub url: String,
    pub final_url: String,
    pub title: String,
    pub content: String,
    pub content_type: String,
    pub retried_with_browser_ua: bool,
}

/// Fetch a public web page safely using the `builtin` anti-SSRF fetcher.
pub async fn builtin_web_fetch(
    raw_url: &str,
    opts: &BuiltinFetchOptions,
) -> Result<BuiltinFetchResult, String> {
    let clean_url = validate_http_url_no_creds(raw_url).map_err(|e| e.to_string())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(TOTAL_TIMEOUT_SECS);

    let honest_res = fetch_with_ua(&clean_url, HONEST_UA, opts, deadline).await;
    match honest_res {
        Ok(page) if !should_retry_with_browser_ua(page.status, &page.rendered_markdown) => {
            Ok(BuiltinFetchResult {
                url: clean_url,
                final_url: page.final_url,
                title: page.title,
                content: truncate_web_content(&page.rendered_markdown, opts.max_inline_chars),
                content_type: page.content_type,
                retried_with_browser_ua: false,
            })
        }
        Ok(honest_page) => {
            if let Ok(browser_page) = fetch_with_ua(&clean_url, BROWSER_UA, opts, deadline).await
                && browser_page.status < 400
                && browser_page.rendered_markdown.len() >= honest_page.rendered_markdown.len()
            {
                return Ok(BuiltinFetchResult {
                    url: clean_url,
                    final_url: browser_page.final_url,
                    title: browser_page.title,
                    content: truncate_web_content(
                        &browser_page.rendered_markdown,
                        opts.max_inline_chars,
                    ),
                    content_type: browser_page.content_type,
                    retried_with_browser_ua: true,
                });
            }
            if honest_page.status >= 400 {
                return Err(format!(
                    "Builtin fetch returned HTTP {}",
                    honest_page.status
                ));
            }
            Ok(BuiltinFetchResult {
                url: clean_url,
                final_url: honest_page.final_url,
                title: honest_page.title,
                content: truncate_web_content(
                    &honest_page.rendered_markdown,
                    opts.max_inline_chars,
                ),
                content_type: honest_page.content_type,
                retried_with_browser_ua: true,
            })
        }
        Err(first_err) => {
            // Do NOT bypass SSRF or size-limit errors by retrying with browser UA!
            if first_err.contains("SSRF")
                || first_err.contains("exceeded")
                || first_err.contains("redirect")
                || first_err.contains("Invalid")
            {
                return Err(first_err);
            }
            match fetch_with_ua(&clean_url, BROWSER_UA, opts, deadline).await {
                Ok(page) if page.status < 400 => Ok(BuiltinFetchResult {
                    url: clean_url,
                    final_url: page.final_url,
                    title: page.title,
                    content: truncate_web_content(&page.rendered_markdown, opts.max_inline_chars),
                    content_type: page.content_type,
                    retried_with_browser_ua: true,
                }),
                _ => Err(first_err),
            }
        }
    }
}

struct SingleFetchOutcome {
    status: u16,
    final_url: String,
    title: String,
    content_type: String,
    rendered_markdown: String,
}

async fn fetch_with_ua(
    start_url: &str,
    user_agent: &str,
    opts: &BuiltinFetchOptions,
    deadline: tokio::time::Instant,
) -> Result<SingleFetchOutcome, String> {
    let mut current_url = Url::parse(start_url).map_err(|e| format!("Invalid URL: {e}"))?;

    for hop in 0..=MAX_FETCH_REDIRECTS {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("Builtin web fetch total timeout (60s) exceeded".to_owned());
        }
        let hop_timeout = remaining.min(Duration::from_secs(PER_HOP_TIMEOUT_SECS));

        // Step 1: Resolve DNS BEFORE every hop and verify ALL returned IPs are public unicast!
        let host = current_url
            .host_str()
            .ok_or_else(|| "URL missing host".to_owned())?
            .to_owned();
        let port = current_url.port_or_known_default().unwrap_or(80);
        let pinned_addrs =
            resolve_and_validate_host(&host, port, opts.allow_loopback_for_tests).await?;

        // Step 2: Pin validated IP addresses directly on reqwest client (defeats DNS Rebinding)
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .connect_timeout(hop_timeout)
            .timeout(hop_timeout)
            .resolve_to_addrs(&host, &pinned_addrs)
            .build()
            .map_err(|e| format!("Failed building pinned HTTP client: {e}"))?;

        let resp = client
            .get(current_url.as_str())
            .header(USER_AGENT, user_agent)
            .header(
                ACCEPT,
                "text/html,application/xhtml+xml,application/pdf,text/plain;q=0.9,*/*;q=0.8",
            )
            .header(ACCEPT_ENCODING, "gzip, deflate")
            .send()
            .await
            .map_err(|e| format!("Fetch network error: {e}"))?;

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop >= MAX_FETCH_REDIRECTS {
                return Err(format!(
                    "Builtin web fetch exceeded maximum redirect hops ({MAX_FETCH_REDIRECTS})"
                ));
            }
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "Redirect response missing Location header".to_owned())?;
            let next_url = current_url
                .join(loc)
                .map_err(|e| format!("Invalid redirect target: {e}"))?;
            validate_http_url_no_creds(next_url.as_str()).map_err(|e| e.to_string())?;
            current_url = next_url;
            continue;
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/plain")
            .to_owned();
        let content_encoding = resp
            .headers()
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();

        let raw_bytes = read_bounded_stream(resp, MAX_FETCH_BYTES).await?;
        let bytes = decompress_bounded(&raw_bytes, &content_encoding, MAX_FETCH_BYTES)?;

        let ct_lower = content_type.to_ascii_lowercase();
        if ct_lower.contains("application/pdf") {
            let pdf_text = extract_pdf_text(&bytes).await?;
            return Ok(SingleFetchOutcome {
                status,
                final_url: current_url.to_string(),
                title: String::new(),
                content_type,
                rendered_markdown: pdf_text,
            });
        }

        let text = String::from_utf8_lossy(&bytes).into_owned();
        if ct_lower.contains("html") {
            // Check `<meta http-equiv="refresh" content="0;url=...">`
            if let Some(meta_target) = extract_meta_refresh_url(&text)
                && hop < MAX_FETCH_REDIRECTS
                && let Ok(next_url) = current_url.join(&meta_target)
                && validate_http_url_no_creds(next_url.as_str()).is_ok()
                && next_url != current_url
            {
                current_url = next_url;
                continue;
            }
            let (title, md) = html_to_markdown(&text);
            return Ok(SingleFetchOutcome {
                status,
                final_url: current_url.to_string(),
                title,
                content_type,
                rendered_markdown: md,
            });
        }

        return Ok(SingleFetchOutcome {
            status,
            final_url: current_url.to_string(),
            title: String::new(),
            content_type,
            rendered_markdown: text,
        });
    }

    Err(format!(
        "Builtin web fetch exceeded maximum redirect hops ({MAX_FETCH_REDIRECTS})"
    ))
}

async fn resolve_and_validate_host(
    host: &str,
    port: u16,
    allow_loopback_for_tests: bool,
) -> Result<Vec<SocketAddr>, String> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("DNS resolution failed for '{host}': {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("DNS resolution returned no addresses for '{host}'"));
    }
    for addr in &addrs {
        let ip = addr.ip();
        if allow_loopback_for_tests && ip.is_loopback() {
            continue;
        }
        if !is_public_unicast_ip(ip) {
            return Err(format!(
                "SSRF blocked: host '{host}' resolved to non-public IP address '{ip}'"
            ));
        }
    }
    Ok(addrs)
}

async fn read_bounded_stream(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Fetch stream error: {e}"))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("Fetched response exceeded {max_bytes} byte limit"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn decompress_bounded(raw: &[u8], encoding: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if encoding.contains("gzip") {
        let mut decoder = GzDecoder::new(raw);
        let mut limited = (&mut decoder).take((max_bytes + 1) as u64);
        limited
            .read_to_end(&mut out)
            .map_err(|e| format!("Failed decompressing gzip body: {e}"))?;
    } else if encoding.contains("deflate") {
        let mut decoder = DeflateDecoder::new(raw);
        let mut limited = (&mut decoder).take((max_bytes + 1) as u64);
        limited
            .read_to_end(&mut out)
            .map_err(|e| format!("Failed decompressing deflate body: {e}"))?;
    } else {
        return Ok(raw.to_vec());
    }
    if out.len() > max_bytes {
        return Err(format!(
            "Decompressed response exceeded {max_bytes} byte limit"
        ));
    }
    Ok(out)
}

fn should_retry_with_browser_ua(status: u16, rendered: &str) -> bool {
    if matches!(status, 401 | 403 | 406 | 429 | 503) {
        return true;
    }
    let lc = rendered.to_ascii_lowercase();
    if rendered.trim().len() < 40
        || lc.contains("just a moment...")
        || lc.contains("enable javascript")
        || lc.contains("checking your browser")
    {
        return true;
    }
    false
}

fn extract_meta_refresh_url(html: &str) -> Option<String> {
    let re = Regex::new(
        r#"(?is)<meta[^>]+http-equiv\s*=\s*["']?refresh["']?[^>]+content\s*=\s*["'][^"']*url\s*=\s*([^"'\s>]+)"#,
    )
    .ok()?;
    re.captures(html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_owned())
}

/// Convert HTML into clean Markdown while preserving tables and JSON-LD, degrading gracefully
/// to plain text if the document exceeds `50,000` HTML elements (`FP-063`).
pub fn html_to_markdown(html: &str) -> (String, String) {
    let title = Regex::new(r"(?is)<title[^>]*>(.*?)</title>")
        .ok()
        .and_then(|re| re.captures(html))
        .and_then(|c| c.get(1))
        .map(|m| decode_html_entities(m.as_str().trim()))
        .unwrap_or_default();

    // Count opening tags to enforce 50,000 DOM element plain-text degradation threshold
    let elem_count = html.matches('<').count();
    if elem_count > MAX_HTML_DOM_ELEMENTS {
        let stripped = strip_all_tags(html);
        return (title, stripped);
    }

    // Preserve compact JSON-LD blocks before removing <script> tags, skipping massive hydration blobs
    const MAX_JSON_LD_TOTAL_CHARS: usize = 4_000;
    let mut json_ld_blocks = Vec::new();
    let mut json_ld_chars = 0usize;
    if let Ok(re_ld) = Regex::new(
        r#"(?is)<script[^>]+type\s*=\s*["']application/ld\+json["'][^>]*>(.*?)</script>"#,
    ) {
        for cap in re_ld.captures_iter(html) {
            if let Some(m) = cap.get(1) {
                let s = m.as_str().trim();
                let len = s.chars().count();
                if !s.is_empty() && json_ld_chars.saturating_add(len) <= MAX_JSON_LD_TOTAL_CHARS {
                    json_ld_chars += len;
                    json_ld_blocks.push(s.to_owned());
                }
            }
        }
    }

    let mut work = html.to_owned();
    // Strip comments, script, style, noscript, svg, and hidden elements
    for pat in [
        r"(?is)<!--.*?-->",
        r"(?is)<script\b[^>]*>.*?</script>",
        r"(?is)<style\b[^>]*>.*?</style>",
        r"(?is)<noscript\b[^>]*>.*?</noscript>",
        r"(?is)<svg\b[^>]*>.*?</svg>",
        r#"(?is)<[^>]+style\s*=\s*["'][^"']*display\s*:\s*none[^"']*["'][^>]*>.*?</[^>]+>"#,
    ] {
        if let Ok(re) = Regex::new(pat) {
            work = re.replace_all(&work, " ").into_owned();
        }
    }

    // Preserve headings, table cells/rows, list items, and paragraphs
    for (pat, rep) in [
        (r"(?is)<h1\b[^>]*>(.*?)</h1>", "\n# $1\n"),
        (r"(?is)<h2\b[^>]*>(.*?)</h2>", "\n## $1\n"),
        (r"(?is)<h3\b[^>]*>(.*?)</h3>", "\n### $1\n"),
        (r"(?is)<li\b[^>]*>(.*?)</li>", "\n- $1"),
        (r"(?is)<tr\b[^>]*>(.*?)</tr>", "\n| $1"),
        (r"(?is)<t[hd]\b[^>]*>(.*?)</t[hd]>", " $1 |"),
        (r"(?is)<(p|div|br|section|article)\b[^>]*>", "\n"),
    ] {
        if let Ok(re) = Regex::new(pat) {
            work = re.replace_all(&work, rep).into_owned();
        }
    }

    let mut md = strip_all_tags(&work);
    if !json_ld_blocks.is_empty() {
        md.push_str("\n\n```json\n");
        md.push_str(&json_ld_blocks.join("\n"));
        md.push_str("\n```");
    }
    (title, md)
}

fn strip_all_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = decode_html_entities(&out);
    let lines: Vec<String> = decoded
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n")
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

async fn extract_pdf_text(pdf_bytes: &[u8]) -> Result<String, String> {
    let mut child = tokio::process::Command::new("pdftotext")
        .arg("-")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed spawning pdftotext: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        let _ = stdin.write_all(pdf_bytes).await;
    }

    let output = tokio::time::timeout(
        Duration::from_secs(PDF_TIMEOUT_SECS),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| "pdftotext timed out after 30s".to_owned())?
    .map_err(|e| format!("pdftotext wait failed: {e}"))?;

    if !output.status.success() {
        return Err(format!("pdftotext exited with status {}", output.status));
    }
    if output.stdout.len() > MAX_FETCH_BYTES {
        return Err("pdftotext output exceeded 20 MiB limit".to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
