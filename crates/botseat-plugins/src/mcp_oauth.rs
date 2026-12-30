//! MCP OAuth 2.1 Metadata Discovery (RFC 9728 / RFC 8414 / OIDC) and Dynamic Client Registration
//! (RFC 7591) for Remote HTTP MCP servers (e.g. Notion, Linear, Granola).
//!
//! Aligned with `@modelcontextprotocol/sdk/client/auth.js` as used in OutcomeGo:
//! 1. Probe the MCP endpoint (checking `WWW-Authenticate` for `resource_metadata` & `scope`) and
//!    fetch RFC 9728 Protected Resource Metadata (`/.well-known/oauth-protected-resource`).
//! 2. Fetch RFC 8414 / OIDC Authorization Server Metadata (`/.well-known/oauth-authorization-server`).
//! 3. Reuse a cached dynamic client when `redirect_uri` and `issuer` still match, or register a
//!    fresh public PKCE client via RFC 7591 `registration_endpoint`.

use std::time::Duration;

use botseat_core::CoreError;
use reqwest::header::{ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;

use crate::redactor::redact_text;

const MCP_OAUTH_TIMEOUT: Duration = Duration::from_secs(15);
const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// RFC 9728 Protected Resource Metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProtectedResourceMetadata {
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

/// RFC 8414 / OIDC Authorization Server Metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizationServerMetadata {
    #[serde(default)]
    pub issuer: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Vec<String>,
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
}

/// RFC 7591 Dynamic Client Registration response subset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicClientRegistration {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub token_endpoint_auth_method: Option<String>,
}

/// Previously registered dynamic client that can be reused if callback URI & issuer match.
#[derive(Debug, Clone)]
pub struct CachedDynamicClient {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub token_endpoint_auth_method: Option<String>,
    pub issuer: Option<String>,
}

/// Complete resolved MCP OAuth endpoints + client credentials ready to build an authorization URL.
#[derive(Debug, Clone)]
pub struct ResolvedMcpOAuth {
    pub issuer: Option<String>,
    pub resource: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub token_endpoint_auth_method: String,
    pub scope: Option<String>,
    pub registered_new_client: bool,
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Validate an OAuth metadata / authorization / token / registration URL:
/// strictly `https://` (or loopback `http://` for local tests) with no embedded userinfo.
pub fn validate_oauth_http_url(raw: &str, label: &str) -> Result<Url, CoreError> {
    let url = Url::parse(raw.trim()).map_err(|e| {
        CoreError::validation("invalid_oauth_endpoint", format!("Invalid {label}: {e}"))
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CoreError::validation(
            "invalid_oauth_endpoint",
            format!("{label} must not contain URL userinfo"),
        ));
    }
    match url.scheme() {
        "https" if url.host().is_some() => Ok(url),
        "http" if is_loopback_host(&url) => Ok(url),
        _ => Err(CoreError::validation(
            "invalid_oauth_endpoint",
            format!("{label} must use https:// (or loopback http:// for local testing)"),
        )),
    }
}

fn url_origin(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(p) => format!("{}://{host}:{p}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    }
}

/// Extract `resource_metadata` and `scope` parameters from a `WWW-Authenticate: Bearer ...` header.
pub fn parse_www_authenticate_bearer(header_value: &str) -> (Option<String>, Option<String>) {
    let mut resource_metadata = None;
    let mut scope = None;

    // Locate Bearer parameters (may appear alongside other challenges).
    let lower = header_value.to_ascii_lowercase();
    let Some(bearer_pos) = lower.find("bearer") else {
        return (None, None);
    };
    let rest = header_value[bearer_pos + "bearer".len()..].trim_start();
    let bytes = rest.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
        {
            i += 1;
        }
        let key = &rest[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut out = String::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                }
                out.push(bytes[i] as char);
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
            }
            out
        } else {
            let val_start = i;
            while i < bytes.len() && bytes[i] != b',' && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            rest[val_start..i].to_owned()
        };

        let trimmed = val.trim().to_owned();
        if !trimmed.is_empty() {
            if key.eq_ignore_ascii_case("resource_metadata") && resource_metadata.is_none() {
                resource_metadata = Some(trimmed);
            } else if key.eq_ignore_ascii_case("scope") && scope.is_none() {
                scope = Some(trimmed);
            }
        }
    }

    (resource_metadata, scope)
}

fn protected_resource_metadata_urls(
    mcp_url: &Url,
    header_metadata_url: Option<&str>,
) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(raw) = header_metadata_url
        && let Ok(parsed) = validate_oauth_http_url(raw, "resource_metadata URL")
    {
        candidates.push(parsed.to_string());
    }
    let origin = url_origin(mcp_url);
    let path = mcp_url.path().trim_end_matches('/');
    if !path.is_empty() && path != "/" {
        let path_scoped = format!("{origin}/.well-known/oauth-protected-resource{path}");
        if !candidates.contains(&path_scoped) {
            candidates.push(path_scoped);
        }
    }
    let root_url = format!("{origin}/.well-known/oauth-protected-resource");
    if !candidates.contains(&root_url) {
        candidates.push(root_url);
    }
    candidates
}

fn authorization_server_metadata_urls(auth_server: &Url) -> Vec<String> {
    let origin = url_origin(auth_server);
    let path = auth_server.path().trim_end_matches('/');
    if path.is_empty() || path == "/" {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    } else {
        vec![
            format!("{origin}/.well-known/oauth-authorization-server{path}"),
            format!("{origin}/.well-known/openid-configuration{path}"),
            format!("{origin}{path}/.well-known/openid-configuration"),
            format!("{origin}/.well-known/oauth-authorization-server"),
            format!("{origin}/.well-known/openid-configuration"),
        ]
    }
}

fn choose_token_endpoint_auth_method(preferred: Option<&str>, supported: &[String]) -> String {
    let pref = preferred
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("none");
    if supported.is_empty() || supported.iter().any(|m| m == pref) {
        return pref.to_owned();
    }
    for candidate in ["none", "client_secret_post", "client_secret_basic"] {
        if supported.iter().any(|m| m == candidate) {
            return candidate.to_owned();
        }
    }
    pref.to_owned()
}

/// Discover OAuth 2.1 metadata for a Remote HTTP MCP endpoint and register a dynamic client
/// (RFC 7591) unless a valid cached client for the same issuer & callback URI is provided.
pub async fn discover_and_register_mcp_oauth(
    mcp_endpoint: &str,
    redirect_uri: &str,
    preferred_auth_method: Option<&str>,
    requested_scope: Option<&str>,
    cached_client: Option<&CachedDynamicClient>,
) -> Result<ResolvedMcpOAuth, CoreError> {
    let mcp_url = validate_oauth_http_url(mcp_endpoint, "MCP endpoint URL")?;

    let client = reqwest::Client::builder()
        .timeout(MCP_OAUTH_TIMEOUT)
        .build()
        .map_err(|e| CoreError::unavailable("mcp_oauth_http_error", e.to_string()))?;

    // 1. Probe MCP endpoint to pick up RFC 9728 `WWW-Authenticate` hints (`resource_metadata`, `scope`).
    // Try GET first; if the Streamable HTTP endpoint returns 405 or omits WWW-Authenticate, fall back to POST.
    let mut header_resource_metadata: Option<String> = None;
    let mut header_scope: Option<String> = None;
    let extract_www_auth = |headers: &reqwest::header::HeaderMap,
                            rm_slot: &mut Option<String>,
                            sc_slot: &mut Option<String>| {
        for value in headers.get_all(WWW_AUTHENTICATE) {
            if let Ok(raw) = value.to_str() {
                let (rm, sc) = parse_www_authenticate_bearer(raw);
                if rm_slot.is_none() {
                    *rm_slot = rm;
                }
                if sc_slot.is_none() {
                    *sc_slot = sc;
                }
            }
        }
    };
    let mut need_post_probe = false;
    match client
        .get(mcp_url.as_str())
        .header(ACCEPT, "application/json, text/event-stream")
        .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
        .send()
        .await
    {
        Ok(resp) => {
            extract_www_auth(
                resp.headers(),
                &mut header_resource_metadata,
                &mut header_scope,
            );
            if header_resource_metadata.is_none()
                && header_scope.is_none()
                && resp.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED
            {
                need_post_probe = true;
            }
        }
        Err(_) => {
            need_post_probe = false;
        }
    }
    if need_post_probe
        && let Ok(resp) = client
            .post(mcp_url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
            .body("{}")
            .send()
            .await
    {
        extract_www_auth(
            resp.headers(),
            &mut header_resource_metadata,
            &mut header_scope,
        );
    }

    // 2. Fetch RFC 9728 Protected Resource Metadata (best-effort; falls back to MCP origin).
    let mut protected_resource: Option<ProtectedResourceMetadata> = None;
    for candidate in protected_resource_metadata_urls(&mcp_url, header_resource_metadata.as_deref())
    {
        if let Ok(resp) = client
            .get(&candidate)
            .header(ACCEPT, "application/json")
            .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
            .send()
            .await
            && resp.status().is_success()
            && let Ok(meta) = resp.json::<ProtectedResourceMetadata>().await
        {
            protected_resource = Some(meta);
            break;
        }
    }

    let mcp_origin = url_origin(&mcp_url);
    let auth_server_raw = protected_resource
        .as_ref()
        .and_then(|pr| pr.authorization_servers.first())
        .map(String::as_str)
        .unwrap_or(mcp_origin.as_str());
    let auth_server_url = validate_oauth_http_url(auth_server_raw, "OAuth authorization server")?;

    // 3. Fetch RFC 8414 / OIDC Authorization Server Metadata.
    let mut auth_server_meta: Option<AuthorizationServerMetadata> = None;
    let mut last_meta_err: Option<String> = None;
    for candidate in authorization_server_metadata_urls(&auth_server_url) {
        match client
            .get(&candidate)
            .header(ACCEPT, "application/json")
            .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<AuthorizationServerMetadata>().await {
                    Ok(meta) => {
                        auth_server_meta = Some(meta);
                        break;
                    }
                    Err(e) => {
                        last_meta_err =
                            Some(format!("Invalid OAuth metadata from {candidate}: {e}"));
                    }
                }
            }
            Ok(resp) => {
                last_meta_err = Some(format!(
                    "OAuth metadata discovery at {candidate} returned HTTP {}",
                    resp.status()
                ));
            }
            Err(e) => {
                last_meta_err = Some(format!(
                    "OAuth metadata discovery at {candidate} failed: {e}"
                ));
            }
        }
    }

    let meta = auth_server_meta.ok_or_else(|| {
        CoreError::unavailable(
            "plugin_oauth_discovery_failed",
            last_meta_err.unwrap_or_else(|| {
                "Could not discover OAuth authorization server metadata for this MCP server"
                    .to_owned()
            }),
        )
    })?;

    let auth_ep = validate_oauth_http_url(&meta.authorization_endpoint, "authorization_endpoint")?
        .to_string();
    let token_ep = validate_oauth_http_url(&meta.token_endpoint, "token_endpoint")?.to_string();
    let issuer = meta
        .issuer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let resource = protected_resource
        .as_ref()
        .and_then(|pr| pr.resource.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let resolved_scope = requested_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(header_scope)
        .or_else(|| {
            protected_resource.as_ref().and_then(|pr| {
                if pr.scopes_supported.is_empty() {
                    None
                } else {
                    Some(pr.scopes_supported.join(" "))
                }
            })
        });

    let auth_method = choose_token_endpoint_auth_method(
        preferred_auth_method,
        &meta.token_endpoint_auth_methods_supported,
    );

    // 4. Reuse cached dynamic client if issuer matches, otherwise run RFC 7591 DCR.
    if let Some(cached) = cached_client
        && !cached.client_id.trim().is_empty()
        && (issuer.is_none() || cached.issuer.is_none() || cached.issuer == issuer)
    {
        return Ok(ResolvedMcpOAuth {
            issuer,
            resource,
            authorization_endpoint: auth_ep,
            token_endpoint: token_ep,
            client_id: cached.client_id.clone(),
            client_secret: cached.client_secret.clone(),
            token_endpoint_auth_method: cached
                .token_endpoint_auth_method
                .clone()
                .unwrap_or(auth_method),
            scope: resolved_scope,
            registered_new_client: false,
        });
    }

    let reg_ep_raw = meta.registration_endpoint.as_deref().ok_or_else(|| {
        CoreError::validation(
            "plugin_oauth_dcr_unsupported",
            "This MCP server does not support OAuth dynamic client registration; configure an OAuth Client ID manually.",
        )
    })?;
    let reg_ep = validate_oauth_http_url(reg_ep_raw, "registration_endpoint")?;

    let mut body = json!({
        "client_name": "BotSeat",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": auth_method,
        "software_id": "botseat",
        "software_version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(ref sc) = resolved_scope
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("scope".to_owned(), json!(sc));
    }

    let reg_resp = client
        .post(reg_ep.as_str())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            CoreError::unavailable(
                "plugin_oauth_dcr_failed",
                format!("OAuth dynamic client registration request failed: {e}"),
            )
        })?;

    let reg_status = reg_resp.status();
    let reg_text = reg_resp.text().await.unwrap_or_default();
    if !reg_status.is_success() {
        let safe_body = redact_text(reg_text.trim(), &[]);
        let summary = if safe_body.chars().count() > 300 {
            format!("{}...", safe_body.chars().take(300).collect::<String>())
        } else {
            safe_body
        };
        return Err(CoreError::unavailable(
            "plugin_oauth_dcr_failed",
            format!("OAuth dynamic client registration failed (HTTP {reg_status}): {summary}"),
        ));
    }

    let reg: DynamicClientRegistration = serde_json::from_str(&reg_text).map_err(|e| {
        CoreError::unavailable(
            "plugin_oauth_dcr_failed",
            format!("Invalid OAuth dynamic client registration response: {e}"),
        )
    })?;
    let client_id = reg.client_id.trim().to_owned();
    if client_id.is_empty() {
        return Err(CoreError::unavailable(
            "plugin_oauth_dcr_failed",
            "OAuth dynamic client registration response omitted client_id",
        ));
    }

    Ok(ResolvedMcpOAuth {
        issuer,
        resource,
        authorization_endpoint: auth_ep,
        token_endpoint: token_ep,
        client_id,
        client_secret: reg
            .client_secret
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        token_endpoint_auth_method: reg
            .token_endpoint_auth_method
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or(auth_method),
        scope: resolved_scope,
        registered_new_client: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderValue, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::Value;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn parses_www_authenticate_bearer_parameters() {
        let header = r#"Bearer realm="OAuth", resource_metadata="https://mcp.notion.com/.well-known/oauth-protected-resource/mcp", scope="default""#;
        let (rm, scope) = parse_www_authenticate_bearer(header);
        assert_eq!(
            rm.as_deref(),
            Some("https://mcp.notion.com/.well-known/oauth-protected-resource/mcp")
        );
        assert_eq!(scope.as_deref(), Some("default"));
    }

    #[tokio::test]
    async fn discovers_metadata_and_registers_dynamic_client_and_reuses_cache() {
        let reg_calls = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let base_prm = base.clone();
        let base_as = base.clone();
        let base_probe = base.clone();
        let reg_counter = reg_calls.clone();

        let app = Router::new()
            .route(
                "/mcp",
                get(move || {
                    let b = base_probe.clone();
                    async move {
                        let mut resp = StatusCode::UNAUTHORIZED.into_response();
                        let hdr = format!(
                            r#"Bearer realm="OAuth", resource_metadata="{b}/.well-known/oauth-protected-resource/mcp", scope="default""#
                        );
                        resp.headers_mut()
                            .insert(WWW_AUTHENTICATE, HeaderValue::from_str(&hdr).unwrap());
                        resp
                    }
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(move || {
                    let b = base_prm.clone();
                    async move {
                        Json(json!({
                            "resource": b,
                            "authorization_servers": [b],
                            "scopes_supported": ["default"]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let b = base_as.clone();
                    async move {
                        Json(json!({
                            "issuer": b,
                            "authorization_endpoint": format!("{b}/authorize"),
                            "token_endpoint": format!("{b}/token"),
                            "registration_endpoint": format!("{b}/register"),
                            "token_endpoint_auth_methods_supported": ["none", "client_secret_post"]
                        }))
                    }
                }),
            )
            .route(
                "/register",
                post(
                    move |State(counter): State<Arc<AtomicUsize>>, Json(body): Json<Value>| async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(body["client_name"], "BotSeat");
                        assert_eq!(body["token_endpoint_auth_method"], "none");
                        assert_eq!(body["redirect_uris"][0], "http://127.0.0.1:43210/callback");
                        (
                            StatusCode::CREATED,
                            Json(json!({
                                "client_id": "dyn-client-123",
                                "token_endpoint_auth_method": "none"
                            })),
                        )
                    },
                ),
            )
            .with_state(reg_counter);

        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let resolved = discover_and_register_mcp_oauth(
            &format!("{base}/mcp"),
            "http://127.0.0.1:43210/callback",
            Some("none"),
            None,
            None,
        )
        .await
        .expect("discovery + DCR should succeed");

        assert_eq!(resolved.issuer.as_deref(), Some(base.as_str()));
        assert_eq!(resolved.resource.as_deref(), Some(base.as_str()));
        assert_eq!(resolved.authorization_endpoint, format!("{base}/authorize"));
        assert_eq!(resolved.token_endpoint, format!("{base}/token"));
        assert_eq!(resolved.client_id, "dyn-client-123");
        assert_eq!(resolved.token_endpoint_auth_method, "none");
        assert_eq!(resolved.scope.as_deref(), Some("default"));
        assert!(resolved.registered_new_client);
        assert_eq!(reg_calls.load(Ordering::SeqCst), 1);

        // Passing cached client with matching issuer skips second DCR call
        let cached = CachedDynamicClient {
            client_id: "dyn-client-123".to_owned(),
            client_secret: None,
            token_endpoint_auth_method: Some("none".to_owned()),
            issuer: Some(base.clone()),
        };
        let reused = discover_and_register_mcp_oauth(
            &format!("{base}/mcp"),
            "http://127.0.0.1:43210/callback",
            Some("none"),
            None,
            Some(&cached),
        )
        .await
        .expect("cached discovery should succeed");
        assert_eq!(reused.client_id, "dyn-client-123");
        assert!(!reused.registered_new_client);
        assert_eq!(reg_calls.load(Ordering::SeqCst), 1);

        srv.abort();
    }
}
