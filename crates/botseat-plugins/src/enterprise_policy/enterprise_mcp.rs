//! Pathway 4 enterprise intranet HTTP-MCP JSON-RPC invocation helper (`FP-082`).

use std::collections::BTreeMap;
use std::time::Duration;

use botseat_core::CoreError;
use serde_json::{Value, json};

/// Execute a standard MCP JSON-RPC 2.0 HTTP call (`tools/list` or `tools/call`) against a
/// Hub-authorized intranet HTTP-MCP endpoint using the employee's locally stored personal token.
pub async fn call_enterprise_mcp_jsonrpc(
    endpoint: &str,
    extra_headers: &BTreeMap<String, String>,
    personal_bearer_token: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Value, CoreError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| CoreError::unavailable("mcp_client_error", e.to_string()))?;

    let mut req = client.post(endpoint).json(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    }));

    for (k, v) in extra_headers {
        req = req.header(k, v);
    }
    if let Some(tok) = personal_bearer_token.filter(|s| !s.trim().is_empty()) {
        req = req.bearer_auth(tok);
    }

    let resp = req.send().await.map_err(|e| {
        CoreError::unavailable(
            "enterprise_mcp_unreachable",
            format!("Intranet HTTP-MCP endpoint unreachable: {e}"),
        )
    })?;

    if !resp.status().is_success() {
        return Err(CoreError::unavailable(
            "enterprise_mcp_error",
            format!("Intranet HTTP-MCP returned HTTP {}", resp.status().as_u16()),
        ));
    }

    resp.json::<Value>().await.map_err(|e| {
        CoreError::unavailable(
            "enterprise_mcp_error",
            format!("Invalid JSON-RPC response from intranet HTTP-MCP: {e}"),
        )
    })
}
