//! Custom MCP-JSON multi-variant parser, line/column diagnostics, conflict detection,
//! secret-masked preview, and masked export (`FP-071`, Requirement 2).

use std::collections::{BTreeMap, BTreeSet};

use botseat_core::CoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

use crate::redactor::{MASKED_SECRET_VALUE, redact_text};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CustomMcpTransport {
    Stdio,
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParseDiagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub code: String,
    pub message: String,
}

/// Secret-free preview item returned to the UI before import confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParsedMcpPreviewItem {
    pub name: String,
    pub transport: CustomMcpTransport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Keys only — secret values are never included in previews.
    #[serde(default)]
    pub env_keys: Vec<String>,
    /// Keys only — secret values are never included in previews.
    #[serde(default)]
    pub header_keys: Vec<String>,
    pub disabled: bool,
    pub selected_by_default: bool,
    pub conflict: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_reason: Option<String>,
    pub requires_stdio_confirm: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Internal import payload (contains raw env/headers for encrypted persistence into `secrets_enc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMcpServerSecretPayload {
    pub name: String,
    pub transport: CustomMcpTransport,
    pub sub_transport: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub disabled: bool,
    pub conflict: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomMcpImportPreview {
    pub servers: Vec<ParsedMcpPreviewItem>,
    pub masked_export_json: String,
    pub errors: Vec<ParseDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct CustomMcpParseOutcome {
    pub preview: CustomMcpImportPreview,
    pub payloads: Vec<ParsedMcpServerSecretPayload>,
}

const KNOWN_SERVER_FIELDS: &[&str] = &[
    "name",
    "type",
    "transport",
    "command",
    "args",
    "url",
    "env",
    "headers",
    "disabled",
    "cwd",
    "envFile",
];

/// Parse custom MCP JSON across all 4 supported top-level formats:
/// 1. `{"mcpServers": {"name": {...}}}`
/// 2. `{"servers": {"name": {...}}}` (VS Code format)
/// 3. Single server object `{"name"?: "...", "command" | "url": ...}`
/// 4. Array of server objects `[{"name": "...", ...}]`
pub fn parse_custom_mcp_json(
    raw_json: &str,
    existing_connection_names: &BTreeSet<String>,
) -> CustomMcpParseOutcome {
    let parsed: Value = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(err) => {
            return CustomMcpParseOutcome {
                preview: CustomMcpImportPreview {
                    servers: Vec::new(),
                    masked_export_json: "{}".to_owned(),
                    errors: vec![ParseDiagnostic {
                        line: Some(err.line()),
                        column: Some(err.column()),
                        server_name: None,
                        field: None,
                        code: "custom_mcp_parse_error".to_owned(),
                        message: format!(
                            "JSON syntax error at line {}, column {}: {}",
                            err.line(),
                            err.column(),
                            redact_text(&err.to_string(), &[])
                        ),
                    }],
                },
                payloads: Vec::new(),
            };
        }
    };

    let mut entries: Vec<(String, Map<String, Value>)> = Vec::new();
    let mut errors: Vec<ParseDiagnostic> = Vec::new();

    match parsed {
        Value::Object(mut obj) => {
            if let Some(mcp_servers) = obj.remove("mcpServers") {
                extract_named_map(mcp_servers, "mcpServers", &mut entries, &mut errors);
            } else if let Some(servers) = obj.remove("servers") {
                extract_named_map(servers, "servers", &mut entries, &mut errors);
            } else {
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("custom-mcp")
                    .to_owned();
                entries.push((name, obj));
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                errors.push(ParseDiagnostic {
                    line: None,
                    column: None,
                    server_name: None,
                    field: None,
                    code: "custom_mcp_parse_error".to_owned(),
                    message: "Server array must contain at least one MCP server".to_owned(),
                });
            }
            for (idx, item) in arr.into_iter().enumerate() {
                match item {
                    Value::Object(map) => {
                        let name = map
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("mcp-server-{}", idx + 1));
                        entries.push((name, map));
                    }
                    _ => errors.push(ParseDiagnostic {
                        line: None,
                        column: None,
                        server_name: Some(format!("[{idx}]")),
                        field: None,
                        code: "custom_mcp_parse_error".to_owned(),
                        message: "Each element in MCP server array must be a JSON object"
                            .to_owned(),
                    }),
                }
            }
        }
        _ => {
            errors.push(ParseDiagnostic {
                line: None,
                column: None,
                server_name: None,
                field: None,
                code: "custom_mcp_parse_error".to_owned(),
                message: "Top-level MCP configuration must be a JSON object or array".to_owned(),
            });
        }
    }

    let mut seen_in_batch: BTreeSet<String> = BTreeSet::new();
    let mut preview_items = Vec::new();
    let mut payloads = Vec::new();
    let mut masked_map = Map::new();

    for (name, map) in entries {
        let mut warnings = Vec::new();
        let mut server_has_error = false;

        // Detect unknown fields & editor variables (`${workspaceFolder}`, `${env:...}`, `envFile`)
        for (k, v) in &map {
            if !KNOWN_SERVER_FIELDS.contains(&k.as_str()) {
                warnings.push(format!("Unknown field '{k}' will be ignored"));
            }
            if k == "envFile" {
                warnings.push(
                    "Editor field 'envFile' is not automatically loaded; configure env vars explicitly"
                        .to_owned(),
                );
            }
            collect_editor_var_warnings(k, v, &mut warnings);
        }

        let raw_type = map
            .get("type")
            .or_else(|| map.get("transport"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());

        let command = match map.get("command") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Some(_) => {
                errors.push(ParseDiagnostic {
                    line: None,
                    column: None,
                    server_name: Some(name.clone()),
                    field: Some("command".to_owned()),
                    code: "custom_mcp_parse_error".to_owned(),
                    message: "Field 'command' must be a non-empty string".to_owned(),
                });
                server_has_error = true;
                None
            }
        };

        let url = match map.get("url") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Some(_) => {
                errors.push(ParseDiagnostic {
                    line: None,
                    column: None,
                    server_name: Some(name.clone()),
                    field: Some("url".to_owned()),
                    code: "custom_mcp_parse_error".to_owned(),
                    message: "Field 'url' must be a non-empty string".to_owned(),
                });
                server_has_error = true;
                None
            }
        };

        // Command and URL are mutually exclusive and exactly one is required
        if command.is_some() && url.is_some() {
            errors.push(ParseDiagnostic {
                line: None,
                column: None,
                server_name: Some(name.clone()),
                field: Some("command/url".to_owned()),
                code: "custom_mcp_parse_error".to_owned(),
                message: "Fields 'command' and 'url' are mutually exclusive".to_owned(),
            });
            server_has_error = true;
        } else if command.is_none() && url.is_none() {
            errors.push(ParseDiagnostic {
                line: None,
                column: None,
                server_name: Some(name.clone()),
                field: Some("command/url".to_owned()),
                code: "custom_mcp_parse_error".to_owned(),
                message: "Either 'command' (stdio) or 'url' (http/sse/streamable-http) is required"
                    .to_owned(),
            });
            server_has_error = true;
        }

        let (transport, sub_transport) = if let Some(ref raw_url) = url {
            if let Err(e) = Url::parse(raw_url).and_then(|u| {
                if matches!(u.scheme(), "http" | "https") {
                    Ok(u)
                } else {
                    Err(url::ParseError::RelativeUrlWithoutBase)
                }
            }) {
                errors.push(ParseDiagnostic {
                    line: None,
                    column: None,
                    server_name: Some(name.clone()),
                    field: Some("url".to_owned()),
                    code: "custom_mcp_parse_error".to_owned(),
                    message: format!("Invalid HTTP(S) URL for server '{name}': {e}"),
                });
                server_has_error = true;
            }
            match raw_type.as_deref() {
                None | Some("http") => (CustomMcpTransport::Http, Some("http".to_owned())),
                Some("sse") => (CustomMcpTransport::Http, Some("sse".to_owned())),
                Some("streamable-http") | Some("streamable_http") => {
                    (CustomMcpTransport::Http, Some("streamable-http".to_owned()))
                }
                Some(other) => {
                    errors.push(ParseDiagnostic {
                        line: None,
                        column: None,
                        server_name: Some(name.clone()),
                        field: Some("type".to_owned()),
                        code: "custom_mcp_parse_error".to_owned(),
                        message: format!(
                            "Incompatible type '{other}' for URL-based server '{name}'"
                        ),
                    });
                    server_has_error = true;
                    (CustomMcpTransport::Http, None)
                }
            }
        } else {
            match raw_type.as_deref() {
                None | Some("stdio") => (CustomMcpTransport::Stdio, Some("stdio".to_owned())),
                Some(other) => {
                    errors.push(ParseDiagnostic {
                        line: None,
                        column: None,
                        server_name: Some(name.clone()),
                        field: Some("type".to_owned()),
                        code: "custom_mcp_parse_error".to_owned(),
                        message: format!(
                            "Incompatible type '{other}' for command-based server '{name}'"
                        ),
                    });
                    server_has_error = true;
                    (CustomMcpTransport::Stdio, None)
                }
            }
        };

        let args = match map.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    if let Some(s) = item.as_str() {
                        out.push(s.to_owned());
                    } else {
                        errors.push(ParseDiagnostic {
                            line: None,
                            column: None,
                            server_name: Some(name.clone()),
                            field: Some("args".to_owned()),
                            code: "custom_mcp_parse_error".to_owned(),
                            message: "All items in 'args' must be strings".to_owned(),
                        });
                        server_has_error = true;
                    }
                }
                out
            }
            Some(_) => {
                errors.push(ParseDiagnostic {
                    line: None,
                    column: None,
                    server_name: Some(name.clone()),
                    field: Some("args".to_owned()),
                    code: "custom_mcp_parse_error".to_owned(),
                    message: "Field 'args' must be an array of strings".to_owned(),
                });
                server_has_error = true;
                Vec::new()
            }
        };

        let env = parse_string_map(
            map.get("env"),
            &name,
            "env",
            &mut errors,
            &mut server_has_error,
        );
        let headers = parse_string_map(
            map.get("headers"),
            &name,
            "headers",
            &mut errors,
            &mut server_has_error,
        );

        let disabled = map
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if disabled {
            warnings.push("Server is marked disabled in configuration".to_owned());
        }

        if server_has_error {
            continue;
        }

        let norm_name = name.to_ascii_lowercase();
        let (conflict, conflict_reason) = if existing_connection_names.contains(&norm_name)
            || existing_connection_names.contains(&name)
        {
            (
                true,
                Some(format!(
                    "Connection '{name}' already exists; skipped by default"
                )),
            )
        } else if !seen_in_batch.insert(norm_name) {
            (
                true,
                Some(format!(
                    "Duplicate server name '{name}' in the same import batch; skipped by default"
                )),
            )
        } else {
            (false, None)
        };

        let env_keys: Vec<String> = env.keys().cloned().collect();
        let header_keys: Vec<String> = headers.keys().cloned().collect();
        let requires_stdio_confirm = transport == CustomMcpTransport::Stdio;
        let selected_by_default = !disabled && !conflict;

        // Build masked export entry (every env and header value replaced with "********")
        let mut masked_entry = Map::new();
        if let Some(ref st) = sub_transport {
            masked_entry.insert("type".to_owned(), json!(st));
        }
        if let Some(ref cmd) = command {
            masked_entry.insert("command".to_owned(), json!(cmd));
        }
        if !args.is_empty() {
            masked_entry.insert("args".to_owned(), json!(args));
        }
        if let Some(ref u) = url {
            masked_entry.insert("url".to_owned(), json!(redact_text(u, &[])));
        }
        if !env.is_empty() {
            let masked_env: Map<String, Value> = env
                .keys()
                .map(|k| (k.clone(), json!(MASKED_SECRET_VALUE)))
                .collect();
            masked_entry.insert("env".to_owned(), Value::Object(masked_env));
        }
        if !headers.is_empty() {
            let masked_headers: Map<String, Value> = headers
                .keys()
                .map(|k| (k.clone(), json!(MASKED_SECRET_VALUE)))
                .collect();
            masked_entry.insert("headers".to_owned(), Value::Object(masked_headers));
        }
        if disabled {
            masked_entry.insert("disabled".to_owned(), json!(true));
        }
        masked_map.insert(name.clone(), Value::Object(masked_entry));

        preview_items.push(ParsedMcpPreviewItem {
            name: name.clone(),
            transport,
            sub_transport: sub_transport.clone(),
            command: command.clone(),
            args: args.clone(),
            url: url.as_deref().map(|u| redact_text(u, &[])),
            env_keys,
            header_keys,
            disabled,
            selected_by_default,
            conflict,
            conflict_reason,
            requires_stdio_confirm,
            warnings: warnings.clone(),
        });

        payloads.push(ParsedMcpServerSecretPayload {
            name,
            transport,
            sub_transport,
            command,
            args,
            url,
            env,
            headers,
            disabled,
            conflict,
            warnings,
        });
    }

    let masked_export_json = serde_json::to_string_pretty(&json!({ "mcpServers": masked_map }))
        .unwrap_or_else(|_| "{}".to_owned());

    CustomMcpParseOutcome {
        preview: CustomMcpImportPreview {
            servers: preview_items,
            masked_export_json,
            errors,
        },
        payloads,
    }
}

/// Validate that importing any `stdio` custom MCP server includes explicit risk confirmation.
pub fn ensure_stdio_confirmed(
    payloads: &[ParsedMcpServerSecretPayload],
    confirm_stdio_execution: bool,
) -> Result<(), CoreError> {
    let has_stdio = payloads
        .iter()
        .any(|p| p.transport == CustomMcpTransport::Stdio);
    if has_stdio && !confirm_stdio_execution {
        return Err(CoreError::validation(
            "stdio_confirmation_required",
            "Importing local stdio MCP commands requires explicit confirmStdioExecution: true",
        ));
    }
    Ok(())
}

fn extract_named_map(
    val: Value,
    root_key: &str,
    entries: &mut Vec<(String, Map<String, Value>)>,
    errors: &mut Vec<ParseDiagnostic>,
) {
    match val {
        Value::Object(map) => {
            if map.is_empty() {
                errors.push(ParseDiagnostic {
                    line: None,
                    column: None,
                    server_name: None,
                    field: Some(root_key.to_owned()),
                    code: "custom_mcp_parse_error".to_owned(),
                    message: format!("'{root_key}' object must contain at least one MCP server"),
                });
                return;
            }
            for (name, server_val) in map {
                match server_val {
                    Value::Object(srv_map) => entries.push((name, srv_map)),
                    _ => errors.push(ParseDiagnostic {
                        line: None,
                        column: None,
                        server_name: Some(name),
                        field: None,
                        code: "custom_mcp_parse_error".to_owned(),
                        message: "Server entry must be a JSON object".to_owned(),
                    }),
                }
            }
        }
        _ => errors.push(ParseDiagnostic {
            line: None,
            column: None,
            server_name: None,
            field: Some(root_key.to_owned()),
            code: "custom_mcp_parse_error".to_owned(),
            message: format!("'{root_key}' must be a JSON object mapping server names to configs"),
        }),
    }
}

fn parse_string_map(
    raw: Option<&Value>,
    server_name: &str,
    field: &str,
    errors: &mut Vec<ParseDiagnostic>,
    server_has_error: &mut bool,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    match raw {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    out.insert(k.clone(), s.to_owned());
                } else {
                    errors.push(ParseDiagnostic {
                        line: None,
                        column: None,
                        server_name: Some(server_name.to_owned()),
                        field: Some(format!("{field}.{k}")),
                        code: "custom_mcp_parse_error".to_owned(),
                        message: format!("Value for '{field}.{k}' must be a string"),
                    });
                    *server_has_error = true;
                }
            }
        }
        Some(_) => {
            errors.push(ParseDiagnostic {
                line: None,
                column: None,
                server_name: Some(server_name.to_owned()),
                field: Some(field.to_owned()),
                code: "custom_mcp_parse_error".to_owned(),
                message: format!("Field '{field}' must be an object of string key-value pairs"),
            });
            *server_has_error = true;
        }
    }
    out
}

fn collect_editor_var_warnings(field: &str, val: &Value, warnings: &mut Vec<String>) {
    match val {
        Value::String(s) => {
            if s.contains("${workspaceFolder}") || s.contains("${env:") || s.contains("${input:") {
                warnings.push(format!(
                    "Field '{field}' contains editor placeholder syntax that is not auto-expanded"
                ));
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_editor_var_warnings(field, item, warnings);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                // Only mention field key, never echo secret values
                if let Value::String(s) = v
                    && (s.contains("${workspaceFolder}")
                        || s.contains("${env:")
                        || s.contains("${input:"))
                {
                    warnings.push(format!(
                        "Field '{field}.{k}' contains editor placeholder syntax"
                    ));
                }
            }
        }
        _ => {}
    }
}
