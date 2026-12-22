//! Controlled OpenAPI 3.x HTTP executor with parameter validation, path percent-encoding,
//! auth injection (`none`/`bearer`/`api_key` Header or Query/`oauth2`), SSRF private-IP guard,
//! 30s timeout, and 2 MiB response body limit (`FP-075`, Requirement 9.2).

use std::time::Duration;

use botseat_core::CoreError;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Method;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::openapi::parser::{OpenApiOperation, OpenApiParamIn, OpenApiParsedSpec};
use crate::redactor::redact_text;
use crate::url_guard::{validate_ssrf_safe_url, validate_ssrf_safe_url_with_dns};

/// Default OpenAPI execution timeout (30 seconds).
pub const DEFAULT_OPENAPI_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard OpenAPI response body size limit (2 MiB).
pub const MAX_OPENAPI_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OpenApiAuthConfig {
    None,
    Bearer { token: String },
    ApiKeyHeader { header_name: String, value: String },
    ApiKeyQuery { param_name: String, value: String },
    Oauth2 { access_token: String },
}

impl OpenApiAuthConfig {
    fn secrets(&self) -> Vec<&str> {
        match self {
            Self::None => Vec::new(),
            Self::Bearer { token } => vec![token.as_str()],
            Self::ApiKeyHeader { value, .. } => vec![value.as_str()],
            Self::ApiKeyQuery { value, .. } => vec![value.as_str()],
            Self::Oauth2 { access_token } => vec![access_token.as_str()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenApiExecuteResult {
    pub status: u16,
    pub body: Value,
    pub content_type: Option<String>,
}

/// Safe HTTP executor for a parsed OpenAPI 3.x specification.
#[derive(Debug, Clone)]
pub struct OpenApiExecutor {
    pub spec: OpenApiParsedSpec,
    pub base_url_override: Option<String>,
    pub auth: OpenApiAuthConfig,
    pub allow_private_endpoint: bool,
    pub timeout: Duration,
    client: reqwest::Client,
}

impl OpenApiExecutor {
    pub fn new(
        spec: OpenApiParsedSpec,
        base_url_override: Option<String>,
        auth: OpenApiAuthConfig,
        allow_private_endpoint: bool,
    ) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_OPENAPI_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| {
                CoreError::unavailable("openapi_client_init", format!("HTTP client error: {e}"))
            })?;
        Ok(Self {
            spec,
            base_url_override,
            auth,
            allow_private_endpoint,
            timeout: DEFAULT_OPENAPI_TIMEOUT,
            client,
        })
    }

    /// Execute a single OpenAPI operation by `tool_name` with validated arguments.
    pub async fn execute(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<OpenApiExecuteResult, CoreError> {
        let op = self
            .spec
            .operations
            .iter()
            .find(|o| o.tool_name == tool_name)
            .ok_or_else(|| {
                CoreError::not_found(
                    "plugin_tool_not_found",
                    format!("OpenAPI operation '{tool_name}' not found"),
                )
            })?;

        self.execute_operation(op, args).await
    }

    async fn execute_operation(
        &self,
        op: &OpenApiOperation,
        args: &Value,
    ) -> Result<OpenApiExecuteResult, CoreError> {
        let args_map = args.as_object().ok_or_else(|| {
            CoreError::validation(
                "invalid_tool_arguments",
                "OpenAPI tool arguments must be a JSON object",
            )
        })?;

        let raw_base = self
            .base_url_override
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.spec.base_url);
        let validated_base = validate_ssrf_safe_url(raw_base, self.allow_private_endpoint)?;

        // Substitute path parameters with strict percent-encoding (defeats path traversal in templates)
        let mut rendered_path = op.path_template.clone();
        let mut query_pairs: Vec<(String, String)> = Vec::new();
        let mut headers = HeaderMap::new();

        for param in &op.parameters {
            let val_opt = args_map.get(&param.name).filter(|v| !v.is_null());
            if param.required && val_opt.is_none() {
                return Err(CoreError::validation(
                    "invalid_tool_arguments",
                    format!("Missing required parameter '{}'", param.name),
                ));
            }
            let Some(val) = val_opt else {
                continue;
            };
            let val_str = scalar_to_string(val)?;
            match param.location {
                OpenApiParamIn::Path => {
                    let encoded = utf8_percent_encode(&val_str, NON_ALPHANUMERIC).to_string();
                    rendered_path = rendered_path.replace(&format!("{{{}}}", param.name), &encoded);
                }
                OpenApiParamIn::Query => {
                    query_pairs.push((param.name.clone(), val_str));
                }
                OpenApiParamIn::Header => {
                    let hn = HeaderName::from_bytes(param.name.as_bytes()).map_err(|_| {
                        CoreError::validation(
                            "invalid_tool_arguments",
                            format!("Invalid HTTP header name '{}'", param.name),
                        )
                    })?;
                    let hv = HeaderValue::from_str(&val_str).map_err(|_| {
                        CoreError::validation(
                            "invalid_tool_arguments",
                            format!("Invalid HTTP header value for '{}'", param.name),
                        )
                    })?;
                    headers.insert(hn, hv);
                }
            }
        }

        // Inject authentication
        match &self.auth {
            OpenApiAuthConfig::None => {}
            OpenApiAuthConfig::Bearer { token } => {
                let hv = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                    CoreError::validation("invalid_auth_header", "Invalid bearer token header")
                })?;
                headers.insert(AUTHORIZATION, hv);
            }
            OpenApiAuthConfig::Oauth2 { access_token } => {
                let hv =
                    HeaderValue::from_str(&format!("Bearer {access_token}")).map_err(|_| {
                        CoreError::validation("invalid_auth_header", "Invalid OAuth2 token header")
                    })?;
                headers.insert(AUTHORIZATION, hv);
            }
            OpenApiAuthConfig::ApiKeyHeader { header_name, value } => {
                let hn = HeaderName::from_bytes(header_name.as_bytes()).map_err(|_| {
                    CoreError::validation("invalid_auth_header", "Invalid API key header name")
                })?;
                let hv = HeaderValue::from_str(value).map_err(|_| {
                    CoreError::validation("invalid_auth_header", "Invalid API key header value")
                })?;
                headers.insert(hn, hv);
            }
            OpenApiAuthConfig::ApiKeyQuery { param_name, value } => {
                query_pairs.push((param_name.clone(), value.clone()));
            }
        }

        // Build final URL and re-verify SSRF guard after path rendering
        let base_str = validated_base.as_str().trim_end_matches('/');
        let path_suffix = if rendered_path.starts_with('/') {
            rendered_path
        } else {
            format!("/{rendered_path}")
        };
        let mut final_url = Url::parse(&format!("{base_str}{path_suffix}")).map_err(|e| {
            CoreError::validation("invalid_endpoint_url", format!("Invalid rendered URL: {e}"))
        })?;
        if !query_pairs.is_empty() {
            let mut qp = final_url.query_pairs_mut();
            for (k, v) in &query_pairs {
                qp.append_pair(k, v);
            }
        }
        let (validated_url, resolved_addrs) =
            validate_ssrf_safe_url_with_dns(final_url.as_str(), self.allow_private_endpoint)
                .await?;

        let method = Method::from_bytes(op.method.as_bytes()).map_err(|_| {
            CoreError::validation(
                "invalid_openapi_spec",
                format!("Invalid method {}", op.method),
            )
        })?;

        // Pin DNS resolution to the verified SocketAddr to defeat DNS rebinding (`P1-4`)
        let pinned_client = if let (Some(host), Some(&first_addr)) =
            (validated_url.host_str(), resolved_addrs.first())
            && host.parse::<std::net::IpAddr>().is_err()
        {
            reqwest::Client::builder()
                .timeout(self.timeout)
                .redirect(reqwest::redirect::Policy::none())
                .resolve(host, first_addr)
                .build()
                .map_err(|e| {
                    CoreError::unavailable("openapi_client_init", format!("HTTP client error: {e}"))
                })?
        } else {
            self.client.clone()
        };

        let mut req_builder = pinned_client
            .request(method, validated_url)
            .headers(headers)
            .timeout(self.timeout);

        if op.has_request_body {
            if let Some(body) = args_map.get("body") {
                req_builder = req_builder
                    .header(CONTENT_TYPE, "application/json")
                    .json(body);
            } else if op.request_body_required {
                return Err(CoreError::validation(
                    "invalid_tool_arguments",
                    "Missing required 'body' payload",
                ));
            }
        }

        let secrets = self.auth.secrets();
        let mut resp = req_builder.send().await.map_err(|e| {
            let msg = redact_text(&e.to_string(), &secrets);
            CoreError::unavailable(
                "openapi_upstream_error",
                format!("OpenAPI request failed: {msg}"),
            )
        })?;

        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        // Enforce hard 2 MiB response body limit while streaming chunks
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            CoreError::unavailable(
                "openapi_upstream_error",
                format!(
                    "Failed reading response body: {}",
                    redact_text(&e.to_string(), &secrets)
                ),
            )
        })? {
            if buf.len().saturating_add(chunk.len()) > MAX_OPENAPI_RESPONSE_BYTES {
                return Err(CoreError::validation(
                    "openapi_response_too_large",
                    format!("OpenAPI response exceeds {MAX_OPENAPI_RESPONSE_BYTES} bytes limit"),
                ));
            }
            buf.extend_from_slice(&chunk);
        }

        let body_val = serde_json::from_slice::<Value>(&buf)
            .unwrap_or_else(|_| json!({ "text": String::from_utf8_lossy(&buf).to_string() }));

        Ok(OpenApiExecuteResult {
            status,
            body: body_val,
            content_type,
        })
    }
}

fn scalar_to_string(v: &Value) -> Result<String, CoreError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(CoreError::validation(
            "invalid_tool_arguments",
            "Path, query, and header parameters must be scalar values",
        )),
    }
}
