//! Pure Rust OpenAPI 3.0/3.1 (JSON & YAML) parser with bounded `$ref` expansion,
//! cycle detection, automatic GET/HEAD read-only tagging, and `DiscoveredMcpTool` generation.

use std::collections::{BTreeMap, BTreeSet};

use botseat_core::CoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use yaml_rust2::{Yaml, YamlLoader};

use crate::host_gate::{DiscoveredMcpTool, McpToolAnnotations};
use crate::manifest::ToolRisk;

/// Hard OpenAPI document limit: 2 MiB (Requirement 9.2).
pub const MAX_OPENAPI_DOC_BYTES: usize = 2 * 1024 * 1024;
/// Maximum `$ref` expansion depth to guard against cyclic/deep schemas.
pub const MAX_REF_DEPTH: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenApiParamIn {
    Path,
    Query,
    Header,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenApiParamSpec {
    pub name: String,
    pub location: OpenApiParamIn,
    pub required: bool,
    pub schema: Value,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenApiOperation {
    pub tool_name: String,
    pub method: String,
    pub path_template: String,
    #[serde(default)]
    pub summary: Option<String>,
    pub read_only: bool,
    pub risk: ToolRisk,
    pub parameters: Vec<OpenApiParamSpec>,
    pub has_request_body: bool,
    pub request_body_required: bool,
    pub input_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenApiParsedSpec {
    pub title: String,
    pub version: String,
    pub base_url: String,
    pub operations: Vec<OpenApiOperation>,
}

impl OpenApiParsedSpec {
    /// Convert all parsed OpenAPI operations into standard `DiscoveredMcpTool` descriptors.
    pub fn to_discovered_tools(&self) -> Vec<DiscoveredMcpTool> {
        self.operations
            .iter()
            .map(|op| DiscoveredMcpTool {
                name: op.tool_name.clone(),
                description: Some(
                    op.summary
                        .clone()
                        .unwrap_or_else(|| format!("{} {}", op.method, op.path_template)),
                ),
                input_schema: op.input_schema.clone(),
                risk: Some(op.risk),
                annotations: Some(McpToolAnnotations {
                    read_only_hint: Some(op.read_only),
                    destructive_hint: Some(op.method == "DELETE"),
                    idempotent_hint: Some(matches!(op.method.as_str(), "GET" | "HEAD" | "PUT")),
                    open_world_hint: Some(true),
                }),
                meta: None,
            })
            .collect()
    }
}

/// Parse an OpenAPI 3.0 / 3.1 document from JSON or YAML bytes.
pub fn parse_openapi_3x(raw_bytes: &[u8]) -> Result<OpenApiParsedSpec, CoreError> {
    if raw_bytes.is_empty() {
        return Err(CoreError::validation(
            "invalid_openapi_spec",
            "OpenAPI document must not be empty",
        ));
    }
    if raw_bytes.len() > MAX_OPENAPI_DOC_BYTES {
        return Err(CoreError::validation(
            "openapi_spec_too_large",
            format!("OpenAPI document exceeds {MAX_OPENAPI_DOC_BYTES} bytes limit"),
        ));
    }

    let raw_str = std::str::from_utf8(raw_bytes).map_err(|_| {
        CoreError::validation(
            "invalid_openapi_spec",
            "OpenAPI document must be valid UTF-8",
        )
    })?;

    let root: Value = if raw_str.trim_start().starts_with('{') {
        serde_json::from_str(raw_str).map_err(|e| {
            CoreError::validation(
                "invalid_openapi_spec",
                format!("Failed to parse OpenAPI JSON: {e}"),
            )
        })?
    } else {
        let docs = YamlLoader::load_from_str(raw_str).map_err(|e| {
            CoreError::validation(
                "invalid_openapi_spec",
                format!("Failed to parse OpenAPI YAML: {e}"),
            )
        })?;
        let first = docs.into_iter().next().ok_or_else(|| {
            CoreError::validation("invalid_openapi_spec", "Empty YAML OpenAPI document")
        })?;
        yaml_to_json(first)?
    };

    let openapi_ver = root
        .get("openapi")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !openapi_ver.starts_with("3.") {
        return Err(CoreError::validation(
            "invalid_openapi_spec",
            format!("Unsupported OpenAPI version '{openapi_ver}'; expected 3.0.x or 3.1.x"),
        ));
    }

    let title = root
        .get("info")
        .and_then(|i| i.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("OpenAPI Connector")
        .to_owned();
    let version = root
        .get("info")
        .and_then(|i| i.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("1.0.0")
        .to_owned();
    let base_url = root
        .get("servers")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|s| s.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/')
        .to_owned();

    let paths = root
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CoreError::validation(
                "invalid_openapi_spec",
                "OpenAPI document is missing 'paths' object",
            )
        })?;

    const HTTP_METHODS: &[&str] = &["get", "head", "post", "put", "patch", "delete"];
    let mut operations = Vec::new();
    let mut used_names: BTreeSet<String> = BTreeSet::new();

    for (path_template, path_item_raw) in paths {
        let mut stack = BTreeSet::new();
        let path_item = resolve_refs(&root, path_item_raw, 0, &mut stack)?;
        let Some(path_obj) = path_item.as_object() else {
            continue;
        };

        let path_level_params = parse_parameters(&root, path_obj.get("parameters"))?;

        for &method_lower in HTTP_METHODS {
            let Some(op_raw) = path_obj.get(method_lower) else {
                continue;
            };
            let mut op_stack = BTreeSet::new();
            let op_val = resolve_refs(&root, op_raw, 0, &mut op_stack)?;
            let Some(op_obj) = op_val.as_object() else {
                continue;
            };

            let method = method_lower.to_ascii_uppercase();
            let raw_name = op_obj
                .get("operationId")
                .and_then(Value::as_str)
                .map(sanitize_tool_name)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| sanitize_tool_name(&format!("{method_lower}_{path_template}")));
            let mut tool_name = raw_name.clone();
            let mut suffix = 2usize;
            while !used_names.insert(tool_name.clone()) {
                tool_name = format!("{raw_name}_{suffix}");
                suffix += 1;
            }

            let op_params = parse_parameters(&root, op_obj.get("parameters"))?;
            let merged_params = merge_parameters(path_level_params.clone(), op_params);

            let (has_request_body, request_body_required, body_schema) =
                if let Some(rb_raw) = op_obj.get("requestBody") {
                    let mut rb_stack = BTreeSet::new();
                    let rb = resolve_refs(&root, rb_raw, 0, &mut rb_stack)?;
                    let required = rb.get("required").and_then(Value::as_bool).unwrap_or(false);
                    let schema = rb
                        .get("content")
                        .and_then(|c| c.get("application/json"))
                        .and_then(|ct| ct.get("schema"))
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"}));
                    (true, required, Some(schema))
                } else {
                    (false, false, None)
                };

            let mut props = Map::new();
            let mut required_fields = Vec::new();
            for p in &merged_params {
                props.insert(p.name.clone(), p.schema.clone());
                if p.required {
                    required_fields.push(Value::String(p.name.clone()));
                }
            }
            if let Some(bs) = body_schema {
                props.insert("body".to_owned(), bs);
                if request_body_required {
                    required_fields.push(Value::String("body".to_owned()));
                }
            }

            let mut input_schema = Map::new();
            input_schema.insert("type".to_owned(), json!("object"));
            input_schema.insert("properties".to_owned(), Value::Object(props));
            if !required_fields.is_empty() {
                input_schema.insert("required".to_owned(), Value::Array(required_fields));
            }

            let read_only = matches!(method.as_str(), "GET" | "HEAD");
            let risk = match method.as_str() {
                "GET" | "HEAD" => ToolRisk::Read,
                "DELETE" => ToolRisk::Destructive,
                _ => ToolRisk::Write,
            };

            let summary = op_obj
                .get("summary")
                .or_else(|| op_obj.get("description"))
                .and_then(Value::as_str)
                .map(str::to_owned);

            operations.push(OpenApiOperation {
                tool_name,
                method,
                path_template: path_template.clone(),
                summary,
                read_only,
                risk,
                parameters: merged_params,
                has_request_body,
                request_body_required,
                input_schema: Value::Object(input_schema),
            });
        }
    }

    if operations.is_empty() {
        return Err(CoreError::validation(
            "invalid_openapi_spec",
            "OpenAPI document defines zero HTTP operations",
        ));
    }

    Ok(OpenApiParsedSpec {
        title,
        version,
        base_url,
        operations,
    })
}

fn parse_parameters(root: &Value, raw: Option<&Value>) -> Result<Vec<OpenApiParamSpec>, CoreError> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in arr {
        let mut stack = BTreeSet::new();
        let resolved = resolve_refs(root, item, 0, &mut stack)?;
        let Some(obj) = resolved.as_object() else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let location = match obj.get("in").and_then(Value::as_str) {
            Some("path") => OpenApiParamIn::Path,
            Some("query") => OpenApiParamIn::Query,
            Some("header") => OpenApiParamIn::Header,
            _ => continue,
        };
        let required = location == OpenApiParamIn::Path
            || obj
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let schema = obj
            .get("schema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "string"}));
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        out.push(OpenApiParamSpec {
            name: name.to_owned(),
            location,
            required,
            schema,
            description,
        });
    }
    Ok(out)
}

fn merge_parameters(
    base: Vec<OpenApiParamSpec>,
    overrides: Vec<OpenApiParamSpec>,
) -> Vec<OpenApiParamSpec> {
    let mut map: BTreeMap<(String, u8), OpenApiParamSpec> = BTreeMap::new();
    let loc_key = |l: OpenApiParamIn| match l {
        OpenApiParamIn::Path => 0,
        OpenApiParamIn::Query => 1,
        OpenApiParamIn::Header => 2,
    };
    for p in base {
        map.insert((p.name.clone(), loc_key(p.location)), p);
    }
    for p in overrides {
        map.insert((p.name.clone(), loc_key(p.location)), p);
    }
    map.into_values().collect()
}

/// Recursively resolve local JSON Pointer `$ref` (`#/components/...`) with cycle detection and max depth 16.
fn resolve_refs(
    root: &Value,
    node: &Value,
    depth: usize,
    active_refs: &mut BTreeSet<String>,
) -> Result<Value, CoreError> {
    if depth > MAX_REF_DEPTH {
        return Err(CoreError::validation(
            "openapi_ref_depth_exceeded",
            format!("OpenAPI $ref nesting exceeded maximum depth of {MAX_REF_DEPTH}"),
        ));
    }
    match node {
        Value::Object(map) => {
            if let Some(ref_str) = map.get("$ref").and_then(Value::as_str) {
                if !ref_str.starts_with("#/") {
                    return Err(CoreError::validation(
                        "openapi_external_ref_forbidden",
                        format!(
                            "External $ref '{ref_str}' is forbidden; only local '#/...' refs are allowed"
                        ),
                    ));
                }
                if !active_refs.insert(ref_str.to_owned()) {
                    // Break cyclic schema gracefully by emitting an opaque object placeholder
                    return Ok(json!({ "type": "object", "description": "cyclic_ref_truncated" }));
                }
                let target = lookup_json_pointer(root, ref_str).ok_or_else(|| {
                    CoreError::validation(
                        "invalid_openapi_ref",
                        format!("Unresolved local $ref '{ref_str}'"),
                    )
                })?;
                let resolved = resolve_refs(root, target, depth + 1, active_refs)?;
                active_refs.remove(ref_str);
                return Ok(resolved);
            }
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), resolve_refs(root, v, depth + 1, active_refs)?);
            }
            Ok(Value::Object(out))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(resolve_refs(root, item, depth + 1, active_refs)?);
            }
            Ok(Value::Array(out))
        }
        other => Ok(other.clone()),
    }
}

fn lookup_json_pointer<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    let stripped = pointer.strip_prefix('#')?;
    if stripped.is_empty() {
        return Some(root);
    }
    let mut curr = root;
    for raw_seg in stripped.trim_start_matches('/').split('/') {
        let seg = raw_seg.replace("~1", "/").replace("~0", "~");
        curr = match curr {
            Value::Object(m) => m.get(&seg)?,
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(curr)
}

fn sanitize_tool_name(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    out.trim_matches('_').to_owned()
}

fn yaml_to_json(yaml: Yaml) -> Result<Value, CoreError> {
    match yaml {
        Yaml::Null | Yaml::BadValue => Ok(Value::Null),
        Yaml::Boolean(b) => Ok(Value::Bool(b)),
        Yaml::Integer(i) => Ok(Value::Number(i.into())),
        Yaml::Real(s) => {
            let f: f64 = s.parse().map_err(|_| {
                CoreError::validation("invalid_openapi_spec", format!("Invalid YAML float '{s}'"))
            })?;
            serde_json::Number::from_f64(f)
                .map(Value::Number)
                .ok_or_else(|| {
                    CoreError::validation(
                        "invalid_openapi_spec",
                        format!("Non-finite YAML float '{s}'"),
                    )
                })
        }
        Yaml::String(s) => Ok(Value::String(s)),
        Yaml::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(yaml_to_json(item)?);
            }
            Ok(Value::Array(out))
        }
        Yaml::Hash(hash) => {
            let mut out = Map::new();
            for (k, v) in hash {
                let key = match k {
                    Yaml::String(s) => s,
                    Yaml::Integer(i) => i.to_string(),
                    Yaml::Boolean(b) => b.to_string(),
                    _ => {
                        return Err(CoreError::validation(
                            "invalid_openapi_spec",
                            "YAML object keys must be scalar strings",
                        ));
                    }
                };
                out.insert(key, yaml_to_json(v)?);
            }
            Ok(Value::Object(out))
        }
        Yaml::Alias(_) => Err(CoreError::validation(
            "invalid_openapi_spec",
            "YAML aliases are not supported in OpenAPI documents",
        )),
    }
}
