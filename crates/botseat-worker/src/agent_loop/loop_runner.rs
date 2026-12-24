//! Multi-turn worker-side `NativeAgentLoop` with dynamic tool catalog (`none` auto-hiding),
//! argument normalization, output token budget trimming, `<untrusted_tool_output>` fencing,
//! real `reqwest` `WebFetch`, pluggable `WebSearchProvider`, interruption settlement,
//! `END_TURN_HOLD_LIMIT = 2`, and PG17 `run_items` persistence (`FP-048`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use botseat_core::bot::{MAX_AVATAR_BYTES, sniff_avatar_image};
use botseat_core::enums::RunItemKind;
use botseat_core::models::RunItem;
use botseat_core::new_uuid_v7;
use botseat_core::sandbox::{
    EndTurnHoldTracker, SandboxExecRequest, SandboxFsOp, SettledToolCall, ToolCallRecord,
    compute_output_token_budget, normalize_tool_arguments, settle_interrupted_tool_calls,
    wrap_untrusted_tool_output,
};
use botseat_db::RuntimeRepo;
use botseat_messaging::{MessageImage, inspect_image_for_vision};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

use crate::plugins::PluginToolBridge;
use crate::sandbox::{AgentHomeStore, SandboxExecutionDriver, SandboxInstanceHandle};

const WEB_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const WEB_FETCH_MAX_BYTES: usize = 512 * 1024;
pub const DISCOVER_TOOLS_NAME: &str = "DiscoverTools";

pub fn default_tool_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescriptor {
    pub name: String,
    pub namespace: String,
    pub description: String,
    #[serde(default = "default_tool_parameters")]
    pub parameters: Value,
    pub requires_sandbox: bool,
    pub untrusted_output: bool,
}

/// Dynamic tool catalog supporting core static tools + lazy category discovery (`DiscoverTools`)
/// and automatic sandbox-tool hiding when `BOTSEAT_SANDBOX_PROVIDER=none`.
#[derive(Debug, Clone, Default)]
pub struct DynamicToolCatalog {
    static_tools: Vec<ToolDescriptor>,
    lazy_namespaces: BTreeMap<String, Vec<ToolDescriptor>>,
    lazy_namespace_descriptions: BTreeMap<String, String>,
    discovered_namespaces: BTreeSet<String>,
    discovered_order: Vec<String>,
}

fn tool_discover_tools() -> ToolDescriptor {
    ToolDescriptor {
        name: DISCOVER_TOOLS_NAME.into(),
        namespace: "core".into(),
        description: "Load full parameter schemas for one or more specialized tool categories listed in <available_tool_categories>. Call this only when the current request needs tools from those categories; once loaded, those tools become directly callable in the next step.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "categories": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "description": "One or more category names from <available_tool_categories> to load (e.g. [\"workspace_admin\"] or [\"memory\", \"tasks_ui\"])"
                }
            },
            "required": ["categories"]
        }),
        requires_sandbox: false,
        untrusted_output: false,
    }
}

impl DynamicToolCatalog {
    pub fn with_defaults() -> Self {
        let mut catalog = Self {
            static_tools: vec![
                ToolDescriptor {
                    name: "SendToUser".into(),
                    namespace: "core".into(),
                    description: "Send a message, downloadable file, desktop job request or structured card directly to the active channel".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["text", "file", "desktop_job", "presentation", "question", "secret"],
                                "description": "Use file for direct attachments without sandbox; desktop_job only in a private chat for sandboxed local Python or LibreOffice. Default text. Use `presentation` (requires `presentation`), `question` (requires `prompt`, optional `options`/`multiSelect`), or `secret` (requires `name`, `prompt`)."
                            },
                            "fileName": {"type":"string","description":"Output basename including extension for file or desktop_job."},
                            "content": {"type":"string","description":"Full UTF-8 content for md, txt, json, csv, html, docx. For native Word formatting use #, ## or ### headings, - or 1. list items, and pipe tables with a |---|---| separator row."},
                            "sheets": {"type":"array","description":"For xlsx: worksheets with name and rows of scalar values. First row is the header.","items":{"type":"object","properties":{"name":{"type":"string"},"rows":{"type":"array","items":{"type":"array","items":{}}}},"required":["name","rows"]}},
                            "slides":{"type":"array","description":"For pptx: one title and newline-separated body per slide.","items":{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"required":["title","body"]}},
                            "engine":{"type":"string","enum":["python","libreoffice"],"description":"For desktop_job. LibreOffice converts one input to pdf, png, docx, xlsx, pptx, odt, ods or odp."},
                            "script":{"type":"string","description":"Only for Python. Read files by their input names in cwd. Write one file to the path in sys.argv[1]. No installation or unrelated actions."},
                            "inputs":{"type":"array","description":"For desktop_job: files attached in this chat. Use their exact names and hashes.","items":{"type":"object","properties":{"fileName":{"type":"string"},"sha256":{"type":"string"}},"required":["fileName","sha256"]}},
                            "text": {
                                "type": "string",
                                "description": "Message body for text delivery, or an optional caption for a file."
                            },
                            "presentation": {
                                "type": "object",
                                "description": "Structured presentation v1 payload (`{ version: 1, title?, places?, blocks: [...] }`) when `type` is `presentation`"
                            },
                            "prompt": {
                                "type": "string",
                                "description": "Prompt text for `question` or `secret` cards"
                            },
                            "options": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional answer choices for `question` cards"
                            },
                            "multiSelect": {
                                "type": "boolean",
                                "description": "Whether multiple choices can be selected in a `question` card"
                            },
                            "name": {
                                "type": "string",
                                "description": "Secret credential identifier when `type` is `secret`"
                            }
                        }
                    }),
                    requires_sandbox: false,
                    untrusted_output: false,
                },
                ToolDescriptor {
                    name: "WebFetch".into(),
                    namespace: "web".into(),
                    description: "Fetch remote HTTP/HTTPS web page or image content. Image URLs (png, jpg, webp, gif) are returned inline with pixel dimensions so you can inspect them.".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "url": {
                                "type": "string",
                                "description": "Full http:// or https:// URL to fetch"
                            }
                        },
                        "required": ["url"]
                    }),
                    requires_sandbox: false,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "WebSearch".into(),
                    namespace: "web".into(),
                    description: "Search public web results using configured search providers"
                        .into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "query": {
                                "type": "string",
                                "description": "Search query string"
                            },
                            "maxResults": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 20,
                                "description": "Maximum number of results to return (default 5)"
                            }
                        },
                        "required": ["query"]
                    }),
                    requires_sandbox: false,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "Shell".into(),
                    namespace: "sandbox".into(),
                    description: "Execute a shell command inside the bot's cloud computer sandbox"
                        .into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "command": {
                                "type": "string",
                                "description": "Shell command to execute"
                            },
                            "cwd": {
                                "type": "string",
                                "description": "Optional working directory inside the sandbox"
                            },
                            "timeoutMs": {
                                "type": "integer",
                                "minimum": 1000,
                                "description": "Optional command timeout in milliseconds"
                            }
                        },
                        "required": ["command"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: false,
                },
                ToolDescriptor {
                    name: "ReadFile".into(),
                    namespace: "sandbox".into(),
                    description: "Read a file from the sandbox workspace. Image files (png, jpg, webp, gif) are returned inline with pixel dimensions so you can inspect them.".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "description": "Relative or absolute path to read inside the sandbox"
                            }
                        },
                        "required": ["path"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: false,
                },
                ToolDescriptor {
                    name: "WriteFile".into(),
                    namespace: "sandbox".into(),
                    description: "Write text content to a file in the sandbox workspace".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "description": "Relative or absolute path to write inside the sandbox"
                            },
                            "content": {
                                "type": "string",
                                "description": "Full text content to write"
                            }
                        },
                        "required": ["path", "content"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: false,
                },
                ToolDescriptor {
                    name: "ListDir".into(),
                    namespace: "sandbox".into(),
                    description: "List files and directories inside the sandbox workspace".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "path": {
                                "type": "string",
                                "description": "Directory path to list (defaults to '.')"
                            }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: false,
                },
            ],
            ..Self::default()
        };

        catalog.register_lazy_category(
            "browser",
            "Control the cloud computer sandbox browser (all 18 CDP tools: navigate, back, tabs, snapshot, click, type, press_key, fill_form, select_option, hover, drag, find, file_upload, handle_dialog, console_messages, wait_for, take_screenshot, run_code).",
            vec![
                ToolDescriptor {
                    name: "browser_navigate".into(),
                    namespace: "browser".into(),
                    description: "Navigate the sandbox browser to a URL".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "url": {
                                "type": "string",
                                "description": "Destination URL to open in the sandbox browser"
                            }
                        },
                        "required": ["url"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_navigate_back".into(),
                    namespace: "browser".into(),
                    description: "Go back to the previous page in browser history".into(),
                    parameters: json!({ "type": "object", "properties": {} }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_tabs".into(),
                    namespace: "browser".into(),
                    description: "List, create, select, or close browser tabs".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "action": {
                                "type": "string",
                                "enum": ["list", "new", "create", "close", "select"],
                                "description": "Tab operation (default list)"
                            },
                            "url": { "type": "string", "description": "URL for new tab" },
                            "targetId": { "type": "string", "description": "Target tab ID to close or select" }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_snapshot".into(),
                    namespace: "browser".into(),
                    description:
                        "Capture an accessibility/DOM snapshot of the current sandbox browser page"
                            .into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {}
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_click".into(),
                    namespace: "browser".into(),
                    description: "Click an element on the current sandbox browser page".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "ref": {
                                "type": "string",
                                "description": "Element reference or selector from browser_snapshot"
                            },
                            "selector": {
                                "type": "string",
                                "description": "Optional CSS selector if ref is not provided"
                            }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_type".into(),
                    namespace: "browser".into(),
                    description: "Type text into an input element on the sandbox browser page"
                        .into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "ref": {
                                "type": "string",
                                "description": "Target input element reference"
                            },
                            "selector": {
                                "type": "string",
                                "description": "Optional CSS selector"
                            },
                            "text": {
                                "type": "string",
                                "description": "Text to type"
                            },
                            "submit": {
                                "type": "boolean",
                                "description": "Whether to press Enter after typing"
                            }
                        },
                        "required": ["text"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_press_key".into(),
                    namespace: "browser".into(),
                    description: "Press a keyboard key (e.g. Enter, Escape, Tab, ArrowDown) in the browser".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "key": { "type": "string", "description": "Key name to dispatch" }
                        },
                        "required": ["key"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_fill_form".into(),
                    namespace: "browser".into(),
                    description: "Fill multiple form fields on the current page in one call".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "fields": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "selector": { "type": "string" },
                                        "ref": { "type": "string" },
                                        "value": { "type": "string" }
                                    }
                                }
                            }
                        },
                        "required": ["fields"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_select_option".into(),
                    namespace: "browser".into(),
                    description: "Select an option in a <select> dropdown element".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "selector": { "type": "string" },
                            "ref": { "type": "string" },
                            "value": { "type": "string", "description": "Option value or text to select" }
                        },
                        "required": ["value"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_hover".into(),
                    namespace: "browser".into(),
                    description: "Move pointer over an element to trigger hover menus or tooltips".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "selector": { "type": "string" },
                            "ref": { "type": "string" }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_drag".into(),
                    namespace: "browser".into(),
                    description: "Drag from one page coordinate or element to another".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "fromX": { "type": "number" },
                            "fromY": { "type": "number" },
                            "toX": { "type": "number" },
                            "toY": { "type": "number" },
                            "startSelector": { "type": "string" },
                            "endSelector": { "type": "string" }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_find".into(),
                    namespace: "browser".into(),
                    description: "Search for visible text or matching DOM elements on the current page".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "description": "Substring or query to find" },
                            "selector": { "type": "string", "description": "Optional CSS selector filter" }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_file_upload".into(),
                    namespace: "browser".into(),
                    description: "Attach one or more local workspace files to a file input element".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "selector": { "type": "string" },
                            "files": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Absolute or workspace-relative file paths"
                            }
                        },
                        "required": ["files"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_handle_dialog".into(),
                    namespace: "browser".into(),
                    description: "Accept or dismiss a JavaScript alert, confirm, or prompt dialog".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "accept": { "type": "boolean" },
                            "promptText": { "type": "string" }
                        },
                        "required": ["accept"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_console_messages".into(),
                    namespace: "browser".into(),
                    description: "Inspect recent browser console messages and errors".into(),
                    parameters: json!({ "type": "object", "properties": {} }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_wait_for".into(),
                    namespace: "browser".into(),
                    description: "Wait for text, a selector, or a short duration on the current page".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "text": { "type": "string" },
                            "selector": { "type": "string" },
                            "timeoutMs": { "type": "integer", "minimum": 100, "maximum": 30000 }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_take_screenshot".into(),
                    namespace: "browser".into(),
                    description: "Take a screenshot of the current sandbox browser page (returned inline for visual inspection)".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "fullPage": {
                                "type": "boolean",
                                "description": "Capture the full scrollable page"
                            }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "browser_run_code".into(),
                    namespace: "browser".into(),
                    description: "Run a JavaScript snippet in the active sandbox browser page context and return its JSON result".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "code": {
                                "type": "string",
                                "description": "JavaScript expression or async IIFE to evaluate in the page"
                            }
                        },
                        "required": ["code"]
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
            ],
        );

        catalog.register_lazy_category(
            "desktop",
            "Observe and control the cloud computer XFCE graphical desktop (Screenshot and Computer mouse/keyboard/app actions).",
            vec![
                ToolDescriptor {
                    name: "Screenshot".into(),
                    namespace: "desktop".into(),
                    description: "Capture a live PNG screenshot of the cloud computer graphical desktop so you can inspect windows, icons, and dialogs.".into(),
                    parameters: json!({ "type": "object", "properties": {} }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
                ToolDescriptor {
                    name: "Computer".into(),
                    namespace: "desktop".into(),
                    description: "Execute one or more graphical desktop actions (move, click, drag, type, key, scroll, open_app, wait, screenshot) on the cloud computer and return an updated desktop screenshot.".into(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "action": {
                                "type": "string",
                                "enum": ["screenshot", "move", "click", "drag", "type", "key", "scroll", "open_app", "wait"],
                                "description": "Single action to execute (or use `actions` for a batch)"
                            },
                            "actions": {
                                "type": "array",
                                "description": "Ordered batch of graphical actions to run before capturing a screenshot",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "action": {
                                            "type": "string",
                                            "enum": ["screenshot", "move", "click", "drag", "type", "key", "scroll", "open_app", "wait"]
                                        },
                                        "x": { "type": "integer" },
                                        "y": { "type": "integer" },
                                        "toX": { "type": "integer" },
                                        "toY": { "type": "integer" },
                                        "button": { "type": "integer", "minimum": 1, "maximum": 3 },
                                        "count": { "type": "integer", "minimum": 1, "maximum": 3 },
                                        "double": { "type": "boolean" },
                                        "text": { "type": "string" },
                                        "key": { "type": "string" },
                                        "keys": { "type": "array", "items": { "type": "string" } },
                                        "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                                        "amount": { "type": "integer", "minimum": 1, "maximum": 20 },
                                        "deltaY": { "type": "integer" },
                                        "app": { "type": "string", "description": "chromium | thunar | terminal | editor | writer | calc | impress | draw" },
                                        "waitMs": { "type": "integer", "minimum": 50, "maximum": 10000 }
                                    },
                                    "required": ["action"]
                                }
                            },
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "toX": { "type": "integer" },
                            "toY": { "type": "integer" },
                            "button": { "type": "integer", "minimum": 1, "maximum": 3 },
                            "count": { "type": "integer", "minimum": 1, "maximum": 3 },
                            "double": { "type": "boolean" },
                            "text": { "type": "string" },
                            "key": { "type": "string" },
                            "keys": { "type": "array", "items": { "type": "string" } },
                            "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                            "amount": { "type": "integer", "minimum": 1, "maximum": 20 },
                            "deltaY": { "type": "integer" },
                            "app": { "type": "string" },
                            "waitMs": { "type": "integer", "minimum": 50, "maximum": 10000 }
                        }
                    }),
                    requires_sandbox: true,
                    untrusted_output: true,
                },
            ],
        );

        catalog
    }

    pub fn register_lazy_namespace(
        &mut self,
        namespace: impl Into<String>,
        tools: Vec<ToolDescriptor>,
    ) {
        self.register_lazy_category(namespace, "", tools);
    }

    pub fn register_lazy_category(
        &mut self,
        namespace: impl Into<String>,
        description: impl Into<String>,
        tools: Vec<ToolDescriptor>,
    ) {
        let ns = namespace.into();
        if tools.is_empty() {
            self.lazy_namespaces.remove(&ns);
            self.lazy_namespace_descriptions.remove(&ns);
            return;
        }
        let desc = description.into();
        if !desc.trim().is_empty() {
            self.lazy_namespace_descriptions.insert(ns.clone(), desc);
        }
        self.lazy_namespaces.insert(ns, tools);
    }

    pub fn discover_namespace(&mut self, namespace: &str) -> usize {
        if let Some(list) = self.lazy_namespaces.get(namespace) {
            if self.discovered_namespaces.insert(namespace.to_owned()) {
                self.discovered_order.push(namespace.to_owned());
            }
            list.len()
        } else {
            0
        }
    }

    /// Return all lazy categories that have at least one eligible tool in this turn.
    pub fn available_categories(
        &self,
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
    ) -> Vec<(String, String, usize)> {
        self.lazy_namespaces
            .iter()
            .filter_map(|(ns, tools)| {
                let count = tools
                    .iter()
                    .filter(|t| {
                        (sandbox_enabled || !t.requires_sandbox)
                            && allowed.is_none_or(|a| a.contains(&t.name))
                    })
                    .count();
                if count == 0 {
                    return None;
                }
                let desc = self
                    .lazy_namespace_descriptions
                    .get(ns)
                    .cloned()
                    .unwrap_or_default();
                Some((ns.clone(), desc, count))
            })
            .collect()
    }

    /// Return names of lazy categories that have eligible tools and are not yet unlocked.
    pub fn undiscovered_category_names(
        &self,
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
    ) -> Vec<String> {
        self.available_categories(sandbox_enabled, allowed)
            .into_iter()
            .filter(|(ns, _, _)| !self.discovered_namespaces.contains(ns))
            .map(|(ns, _, _)| ns)
            .collect()
    }

    /// Unlock one or more lazy categories, returning `(unlocked, not_found)`.
    #[allow(clippy::type_complexity)]
    pub fn discover_categories(
        &mut self,
        categories: &[String],
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
    ) -> (Vec<(String, Vec<(String, String)>)>, Vec<String>) {
        let mut unlocked = Vec::new();
        let mut not_found = Vec::new();
        let mut seen = BTreeSet::new();

        for raw in categories {
            let ns = raw.trim();
            if ns.is_empty() || !seen.insert(ns.to_owned()) {
                continue;
            }
            let Some(tools) = self.lazy_namespaces.get(ns) else {
                not_found.push(ns.to_owned());
                continue;
            };
            let visible: Vec<(String, String)> = tools
                .iter()
                .filter(|t| {
                    (sandbox_enabled || !t.requires_sandbox)
                        && allowed.is_none_or(|a| a.contains(&t.name))
                })
                .map(|t| (t.name.clone(), concise_tool_summary(&t.description)))
                .collect();
            if visible.is_empty() {
                not_found.push(ns.to_owned());
                continue;
            }
            if self.discovered_namespaces.insert(ns.to_owned()) {
                self.discovered_order.push(ns.to_owned());
            }
            unlocked.push((ns.to_owned(), visible));
        }

        (unlocked, not_found)
    }

    /// Return all visible tools for the current turn, automatically hiding sandbox tools
    /// when `sandbox_enabled == false` (`BOTSEAT_SANDBOX_PROVIDER=none`) and exposing
    /// `DiscoverTools` whenever at least one lazy category is available.
    pub fn visible_tools(&self, sandbox_enabled: bool) -> Vec<ToolDescriptor> {
        self.visible_tools_filtered(sandbox_enabled, None)
    }

    /// Filtered variant respecting `allowed_tools` while preserving `DiscoverTools` whenever
    /// at least one lazy category contains an allowed tool, and appending discovered categories
    /// in stable discovery order to maximize Prompt Cache hits.
    pub fn visible_tools_filtered(
        &self,
        sandbox_enabled: bool,
        allowed: Option<&BTreeSet<String>>,
    ) -> Vec<ToolDescriptor> {
        let mut out: Vec<ToolDescriptor> = self
            .static_tools
            .iter()
            .filter(|t| {
                (sandbox_enabled || !t.requires_sandbox)
                    && allowed.is_none_or(|a| a.contains(&t.name))
            })
            .cloned()
            .collect();

        let has_lazy = !self
            .available_categories(sandbox_enabled, allowed)
            .is_empty();
        if has_lazy {
            out.push(tool_discover_tools());
        }

        for ns in &self.discovered_order {
            if let Some(extra) = self.lazy_namespaces.get(ns) {
                for tool in extra.iter().filter(|t| {
                    (sandbox_enabled || !t.requires_sandbox)
                        && allowed.is_none_or(|a| a.contains(&t.name))
                }) {
                    if !out.iter().any(|existing| existing.name == tool.name) {
                        out.push(tool.clone());
                    }
                }
            }
        }
        out
    }

    pub fn is_untrusted_tool(&self, tool_name: &str) -> bool {
        if matches!(tool_name, "WebFetch" | "WebSearch") || tool_name.starts_with("browser_") {
            return true;
        }
        self.static_tools
            .iter()
            .chain(self.lazy_namespaces.values().flatten())
            .any(|t| t.name == tool_name && t.untrusted_output)
    }
}

fn concise_tool_summary(description: &str) -> String {
    let trimmed = description.trim();
    let first_sentence = trimmed.split(". ").next().unwrap_or(trimmed).trim();
    if first_sentence.chars().count() <= 140 {
        first_sentence.to_owned()
    } else {
        let truncated: String = first_sentence.chars().take(137).collect();
        format!("{truncated}...")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ModelToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImage>,
}

impl AgentTurnMessage {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }
}

/// Structured tool execution output supporting optional inline multimodal images (e.g., `ReadFile`,
/// `WebFetch` on image URLs, or `UpdateAvatar` inspection/confirmation previews).
#[derive(Debug, Clone, Default)]
pub struct ToolExecutionOutput {
    pub text: String,
    pub images: Vec<MessageImage>,
}

impl ToolExecutionOutput {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }

    pub fn with_image(text: impl Into<String>, image: MessageImage) -> Self {
        Self {
            text: text.into(),
            images: vec![image],
        }
    }
}

impl From<String> for ToolExecutionOutput {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}

/// Optional domain-specific tool handler attached to `NativeAgentLoop` (e.g., `SendToUser`
/// message persistence, Spec 005 memory curation tools, or Spec 006 Outcome tools).
#[async_trait]
pub trait CustomToolHandler: Send + Sync {
    /// Additional tool descriptors surfaced to the model.
    fn extra_tools(&self) -> Vec<ToolDescriptor> {
        Vec::new()
    }

    /// Return `Ok(Some(output))` when this handler handled `tool_name`, or `Ok(None)` to let
    /// `NativeAgentLoop` fall through to built-in/plugin/sandbox tools.
    async fn handle_tool(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError>;

    /// Extended tool handler that also receives the active sandbox driver/handle and may return
    /// inline multimodal images alongside text output. Defaults to `handle_tool`.
    async fn handle_tool_rich(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
        _sandbox: &dyn SandboxExecutionDriver,
        _sandbox_handle: Option<&SandboxInstanceHandle>,
    ) -> Result<Option<ToolExecutionOutput>, CoreError> {
        self.handle_tool(call_id, tool_name, args, cfg)
            .await
            .map(|opt| opt.map(ToolExecutionOutput::text))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelToolCall {
    pub call_id: String,
    pub tool_name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct ModelTurnInput {
    pub messages: Vec<AgentTurnMessage>,
    pub available_tools: Vec<ToolDescriptor>,
    /// Optional explicit output token cap. `None` defers to upstream model metadata / provider default.
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelTurnOutput {
    pub assistant_text: Option<String>,
    pub tool_calls: Vec<ModelToolCall>,
    pub waiting_for_user_input: bool,
    pub estimated_tokens_used: u32,
    pub finish_reason: Option<String>,
}

/// Pluggable worker-side model gateway (`Spec 008` `LlmGateway` in production, mocks in tests).
#[async_trait]
pub trait ModelTurnProvider: Send + Sync {
    async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError>;
}

/// Pluggable worker-side web search provider (`Spec 008` search providers in production).
/// When unconfigured, `WebSearch` honestly fails with `not_configured` (never fakes success).
#[async_trait]
pub trait WebSearchProvider: Send + Sync {
    async fn search(&self, query: &str, max_results: usize) -> Result<String, CoreError>;
}

#[derive(Debug, Clone)]
pub struct AgentTurnConfig {
    pub run_id: Uuid,
    pub bot_id: String,
    /// Optional context window limit override. `None` defers to user settings / upstream model metadata.
    pub context_window_limit: Option<u32>,
    pub compaction_reserve_tokens: u32,
    /// Optional explicit output token cap. `None` defers to upstream model metadata / provider default.
    pub requested_max_output_tokens: Option<u32>,
    pub max_steps: usize,
    /// Optional system prompt prepended ahead of conversation messages.
    pub system_prompt: Option<String>,
    /// Optional prior conversation history inserted before the current user prompt.
    pub initial_messages: Vec<AgentTurnMessage>,
    /// Optional strict tool whitelist (e.g. `apply_voice_digest_isolation` or `TurnAccessGuard`).
    pub allowed_tools: Option<Vec<String>>,
}

impl Default for AgentTurnConfig {
    fn default() -> Self {
        Self {
            run_id: new_uuid_v7(),
            bot_id: "bot-default".to_owned(),
            context_window_limit: None,
            compaction_reserve_tokens: 16_000,
            requested_max_output_tokens: None,
            max_steps: 32,
            system_prompt: None,
            initial_messages: Vec::new(),
            allowed_tools: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentTurnOutcome {
    pub final_text: String,
    pub steps_executed: usize,
    pub end_turn_holds_triggered: usize,
    pub interrupted: bool,
    pub settled_interrupted_calls: Vec<SettledToolCall>,
    pub messages: Vec<AgentTurnMessage>,
    pub workspace_revision: Option<u64>,
}

/// Optional slow-tool voice narrator hook for single-chat DM voice turns (`Spec 009`, `FP-058`).
/// Strictly receives ONLY `tool_name` (never arguments, file paths, commands, or output).
#[async_trait]
pub trait VoiceToolNarratorHook: Send + Sync {
    /// Called immediately before a tool starts; returns a cancellation token that the loop
    /// cancels as soon as the tool finishes so fast tools never speak unnecessary narration.
    async fn on_tool_start(&self, tool_name: &str) -> CancellationToken;
}

/// Worker-side `NativeAgentLoop` driving `ModelTurnProvider` + `SandboxExecutionDriver` + `AgentHomeStore`.
pub struct NativeAgentLoop {
    model: Arc<dyn ModelTurnProvider>,
    sandbox: Arc<dyn SandboxExecutionDriver>,
    web_search: Option<Arc<dyn WebSearchProvider>>,
    plugin_tools: Option<Arc<dyn PluginToolBridge>>,
    custom_tools: Option<Arc<dyn CustomToolHandler>>,
    voice_narrator: Option<Arc<dyn VoiceToolNarratorHook>>,
    http: reqwest::Client,
    pool: Option<PgPool>,
    catalog: DynamicToolCatalog,
}

impl NativeAgentLoop {
    pub fn new(
        model: Arc<dyn ModelTurnProvider>,
        sandbox: Arc<dyn SandboxExecutionDriver>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(WEB_FETCH_TIMEOUT)
            .user_agent("BotSeat-Worker/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            model,
            sandbox,
            web_search: None,
            plugin_tools: None,
            custom_tools: None,
            voice_narrator: None,
            http,
            pool: None,
            catalog: DynamicToolCatalog::with_defaults(),
        }
    }

    pub fn with_pg_pool(mut self, pool: PgPool) -> Self {
        self.pool = Some(pool);
        self
    }

    pub fn with_web_search_provider(mut self, provider: Arc<dyn WebSearchProvider>) -> Self {
        self.web_search = Some(provider);
        self
    }

    pub fn with_plugin_tool_bridge(mut self, bridge: Arc<dyn PluginToolBridge>) -> Self {
        self.plugin_tools = Some(bridge);
        self
    }

    pub fn with_custom_tool_handler(mut self, handler: Arc<dyn CustomToolHandler>) -> Self {
        self.custom_tools = Some(handler);
        self
    }

    pub fn with_voice_tool_narrator(mut self, narrator: Arc<dyn VoiceToolNarratorHook>) -> Self {
        self.voice_narrator = Some(narrator);
        self
    }

    pub fn catalog_mut(&mut self) -> &mut DynamicToolCatalog {
        &mut self.catalog
    }

    /// Execute a full multi-step native agent loop inside `worker`.
    pub async fn run_turn(
        &mut self,
        cfg: &AgentTurnConfig,
        user_prompt: &str,
        sandbox_handle: Option<&SandboxInstanceHandle>,
        home_store: Option<(&AgentHomeStore, &Path)>,
        cancel: CancellationToken,
    ) -> Result<AgentTurnOutcome, CoreError> {
        let mut messages = Vec::new();
        if let Some(sys) = cfg
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            messages.push(AgentTurnMessage::new("system", sys));
        }
        messages.extend(cfg.initial_messages.iter().cloned());
        if !user_prompt.is_empty() || messages.is_empty() {
            messages.push(AgentTurnMessage::new("user", user_prompt));
        }
        let mut used_tokens = (user_prompt.len() as u32 / 4).max(16);
        let mut hold_tracker = EndTurnHoldTracker::default();
        let mut steps_executed = 0usize;
        let mut final_text = String::new();
        let mut sequence = 0i32;
        let mut sent_to_user_in_turn = false;
        let mut empty_turn_retries = 0usize;

        let sandbox_enabled = self.sandbox.exposes_sandbox_tools();
        let allowed_set: Option<BTreeSet<String>> = cfg
            .allowed_tools
            .as_ref()
            .map(|list| list.iter().cloned().collect());

        for _ in 0..cfg.max_steps {
            if cancel.is_cancelled() {
                return self
                    .finish_with_checkpoint(
                        cfg,
                        sandbox_handle,
                        home_store,
                        AgentTurnOutcome {
                            final_text,
                            steps_executed,
                            end_turn_holds_triggered: hold_tracker.holds_used(),
                            interrupted: true,
                            settled_interrupted_calls: Vec::new(),
                            messages,
                            workspace_revision: None,
                        },
                    )
                    .await;
            }

            let max_output_tokens =
                match (cfg.context_window_limit, cfg.requested_max_output_tokens) {
                    (Some(ctx_limit), Some(req_max)) => Some(compute_output_token_budget(
                        ctx_limit,
                        used_tokens,
                        cfg.compaction_reserve_tokens,
                        req_max,
                    )),
                    (None, Some(req_max)) => Some(req_max),
                    (Some(ctx_limit), None) => {
                        let available = ctx_limit
                            .saturating_sub(used_tokens)
                            .saturating_sub(cfg.compaction_reserve_tokens);
                        Some(available.max(256))
                    }
                    (None, None) => None,
                };
            let mut available_tools = self
                .catalog
                .visible_tools_filtered(sandbox_enabled, allowed_set.as_ref());
            if let Some(custom) = &self.custom_tools {
                for extra in custom.extra_tools() {
                    if let Some(ref allow) = allowed_set
                        && !allow.contains(&extra.name)
                    {
                        continue;
                    }
                    if let Some(slot) = available_tools.iter_mut().find(|t| t.name == extra.name) {
                        *slot = extra;
                    } else {
                        available_tools.push(extra);
                    }
                }
            }
            if let Some(bridge) = &self.plugin_tools {
                match bridge.visible_plugin_tools(user_prompt).await {
                    Ok(ptools) => {
                        for pt in ptools {
                            if let Some(ref allow) = allowed_set
                                && !allow.contains(&pt.name)
                            {
                                continue;
                            }
                            if !available_tools.iter().any(|t| t.name == pt.name) {
                                available_tools.push(pt);
                            }
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "Failed loading visible plugin tools for agent turn");
                    }
                }
            }
            let model_out = self
                .model
                .next_turn(&ModelTurnInput {
                    messages: messages.clone(),
                    available_tools,
                    max_output_tokens,
                })
                .await?;
            steps_executed += 1;
            used_tokens = used_tokens.saturating_add(model_out.estimated_tokens_used.max(32));

            let has_visible_text = model_out
                .assistant_text
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty());

            if let Some(txt) = &model_out.assistant_text
                && !txt.trim().is_empty()
            {
                final_text = txt.clone();
                messages.push(AgentTurnMessage {
                    role: "assistant".to_owned(),
                    content: txt.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: model_out.tool_calls.clone(),
                    images: Vec::new(),
                });
                sequence += 1;
                self.persist_run_item(
                    cfg.run_id,
                    sequence,
                    RunItemKind::AgentMessage,
                    "completed",
                    json!({ "text": txt }),
                )
                .await;
            } else if !model_out.tool_calls.is_empty() {
                messages.push(AgentTurnMessage {
                    role: "assistant".to_owned(),
                    content: String::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: model_out.tool_calls.clone(),
                    images: Vec::new(),
                });
            }

            if model_out.tool_calls.is_empty() {
                let truncated_empty = !has_visible_text
                    && is_length_finish_reason(model_out.finish_reason.as_deref());
                let empty_without_progress =
                    !has_visible_text && !sent_to_user_in_turn && final_text.trim().is_empty();

                if truncated_empty || empty_without_progress {
                    let reason = model_out.finish_reason.as_deref().unwrap_or("unknown");
                    if empty_turn_retries < 1 {
                        empty_turn_retries += 1;
                        warn!(
                            run_id = %cfg.run_id,
                            step = steps_executed,
                            finish_reason = %reason,
                            "Model returned no visible text or tool calls; injecting recovery reminder and retrying once"
                        );
                        let reminder = if truncated_empty {
                            "Your previous response hit the output token limit before producing any tool call or visible answer. Keep reasoning concise and immediately execute the required tool call or reply directly to the user."
                        } else {
                            "Your previous response produced no visible text or tool calls. Please complete the user's request with a concrete reply or tool call."
                        };
                        messages.push(AgentTurnMessage::new("system", reminder));
                        continue;
                    }

                    let (code, err_msg) = if truncated_empty {
                        (
                            "model_output_truncated",
                            format!(
                                "Model response was truncated (finish_reason='{reason}') before producing any visible text or tool call"
                            ),
                        )
                    } else {
                        (
                            "empty_model_response",
                            format!(
                                "Model finished (finish_reason='{reason}') without producing any visible text or tool call"
                            ),
                        )
                    };
                    sequence += 1;
                    self.persist_run_item(
                        cfg.run_id,
                        sequence,
                        RunItemKind::Error,
                        "failed",
                        json!({
                            "errorCode": code,
                            "errorMessage": err_msg,
                            "finishReason": reason,
                            "step": steps_executed,
                        }),
                    )
                    .await;
                    return Err(CoreError::unavailable(code, err_msg));
                }
                break;
            }

            let mut records: Vec<ToolCallRecord> = model_out
                .tool_calls
                .iter()
                .map(|c| ToolCallRecord {
                    call_id: c.call_id.clone(),
                    tool_name: c.tool_name.clone(),
                    completed: false,
                    interrupted_error: None,
                    output: None,
                })
                .collect();
            let mut batch_failures = 0usize;

            for (idx, call) in model_out.tool_calls.iter().enumerate() {
                if cancel.is_cancelled() {
                    let settled = settle_interrupted_tool_calls(&records);
                    for s in &settled {
                        messages.push(AgentTurnMessage {
                            role: "tool".to_owned(),
                            content: s.message.clone(),
                            tool_call_id: Some(s.call_id.clone()),
                            tool_name: Some(s.tool_name.clone()),
                            tool_calls: Vec::new(),
                            images: Vec::new(),
                        });
                    }
                    return self
                        .finish_with_checkpoint(
                            cfg,
                            sandbox_handle,
                            home_store,
                            AgentTurnOutcome {
                                final_text,
                                steps_executed,
                                end_turn_holds_triggered: hold_tracker.holds_used(),
                                interrupted: true,
                                settled_interrupted_calls: settled,
                                messages,
                                workspace_revision: None,
                            },
                        )
                        .await;
                }

                let norm_args = normalize_tool_arguments(&call.arguments);
                let logged_args = run_item_arguments(&norm_args);
                sequence += 1;
                // Record the call as `running` first so clients can show live activity
                // (e.g. "Searching the web") while the tool executes.
                let live_item_id = self
                    .persist_run_item(
                        cfg.run_id,
                        sequence,
                        RunItemKind::Tool,
                        "running",
                        json!({
                            "callId": call.call_id,
                            "toolName": call.tool_name,
                            "arguments": logged_args,
                        }),
                    )
                    .await;
                let narration_cancel = if let Some(ref narrator) = self.voice_narrator {
                    Some(narrator.on_tool_start(&call.tool_name).await)
                } else {
                    None
                };
                let exec_res = self
                    .dispatch_tool(
                        &call.call_id,
                        &call.tool_name,
                        &norm_args,
                        cfg,
                        sandbox_handle,
                    )
                    .await;
                if let Some(tok) = narration_cancel {
                    tok.cancel();
                }

                match exec_res {
                    Ok(tool_out) => {
                        if call.tool_name == "SendToUser" {
                            sent_to_user_in_turn = true;
                        }
                        let is_plugin_tool = call.tool_name.contains(':')
                            || matches!(
                                call.tool_name.as_str(),
                                "catalog_search" | "catalog_load" | "catalog_execute"
                            );
                        let fenced =
                            if self.catalog.is_untrusted_tool(&call.tool_name) || is_plugin_tool {
                                wrap_untrusted_tool_output(&call.tool_name, &tool_out.text)
                            } else {
                                tool_out.text
                            };
                        records[idx].completed = true;
                        records[idx].output = Some(fenced.clone());
                        messages.push(AgentTurnMessage {
                            role: "tool".to_owned(),
                            content: fenced.clone(),
                            tool_call_id: Some(call.call_id.clone()),
                            tool_name: Some(call.tool_name.clone()),
                            tool_calls: Vec::new(),
                            images: tool_out.images,
                        });
                        prune_older_tool_images(&mut messages, 2);
                        self.settle_run_item(
                            live_item_id,
                            cfg.run_id,
                            sequence,
                            RunItemKind::Tool,
                            "completed",
                            json!({
                                "callId": call.call_id,
                                "toolName": call.tool_name,
                                "arguments": logged_args,
                                "output": fenced,
                            }),
                        )
                        .await;
                    }
                    Err(err) => {
                        batch_failures += 1;
                        records[idx].completed = true;
                        records[idx].output =
                            Some(format!("ERROR({}): {}", err.code(), err.message()));
                        messages.push(AgentTurnMessage {
                            role: "tool".to_owned(),
                            content: format!(
                                "Tool '{}' failed ({}): {}",
                                call.tool_name,
                                err.code(),
                                err.message()
                            ),
                            tool_call_id: Some(call.call_id.clone()),
                            tool_name: Some(call.tool_name.clone()),
                            tool_calls: Vec::new(),
                            images: Vec::new(),
                        });
                        self.settle_run_item(
                            live_item_id,
                            cfg.run_id,
                            sequence,
                            RunItemKind::Tool,
                            "failed",
                            json!({
                                "callId": call.call_id,
                                "toolName": call.tool_name,
                                "arguments": logged_args,
                                "errorCode": err.code(),
                                "errorMessage": err.message(),
                            }),
                        )
                        .await;
                    }
                }
            }

            if model_out.assistant_text.is_some()
                && let Some(reminder) =
                    hold_tracker.should_hold(batch_failures, model_out.waiting_for_user_input)
            {
                messages.push(AgentTurnMessage::new("system", reminder));
                continue;
            }
        }

        // If the turn exhausted `max_steps` while still executing tools (common in multi-step
        // browser/desktop research), run one final tool-free wrap-up turn so the gathered findings
        // are summarized for the user instead of failing with `empty_agent_reply`.
        if final_text.trim().is_empty()
            && !sent_to_user_in_turn
            && !cancel.is_cancelled()
            && steps_executed >= cfg.max_steps
        {
            messages.push(AgentTurnMessage::new(
                "system",
                "Tool step limit reached for this turn. Do not call any more tools; provide a clear final response summarizing what you accomplished and gathered so far.",
            ));
            if let Ok(wrap_out) = self
                .model
                .next_turn(&ModelTurnInput {
                    messages: messages.clone(),
                    available_tools: Vec::new(),
                    max_output_tokens: cfg.requested_max_output_tokens,
                })
                .await
            {
                steps_executed += 1;
                if let Some(txt) = wrap_out.assistant_text
                    && !txt.trim().is_empty()
                {
                    final_text = txt.clone();
                    messages.push(AgentTurnMessage::new("assistant", txt.clone()));
                    sequence += 1;
                    self.settle_run_item(
                        None,
                        cfg.run_id,
                        sequence,
                        RunItemKind::AgentMessage,
                        "completed",
                        json!({ "text": txt }),
                    )
                    .await;
                }
            }
        }

        self.finish_with_checkpoint(
            cfg,
            sandbox_handle,
            home_store,
            AgentTurnOutcome {
                final_text,
                steps_executed,
                end_turn_holds_triggered: hold_tracker.holds_used(),
                interrupted: false,
                settled_interrupted_calls: Vec::new(),
                messages,
                workspace_revision: None,
            },
        )
        .await
    }

    async fn dispatch_tool(
        &mut self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
        sandbox_handle: Option<&SandboxInstanceHandle>,
    ) -> Result<ToolExecutionOutput, CoreError> {
        let is_discover_call = matches!(tool_name, DISCOVER_TOOLS_NAME | "discover_tools");
        let sandbox_enabled = self.sandbox.exposes_sandbox_tools();
        let allowed_set: Option<BTreeSet<String>> = cfg
            .allowed_tools
            .as_ref()
            .map(|list| list.iter().cloned().collect());
        if let Some(ref allow) = allowed_set
            && !allow.contains(tool_name)
        {
            let allow_discover = is_discover_call
                && !self
                    .catalog
                    .available_categories(sandbox_enabled, Some(allow))
                    .is_empty();
            if !allow_discover {
                return Err(CoreError::forbidden(
                    "tool_not_allowed",
                    format!(
                        "Tool '{tool_name}' is not permitted in this turn's allowedTools policy"
                    ),
                ));
            }
        }

        if is_discover_call {
            let mut requested: Vec<String> = Vec::new();
            if let Some(arr) = args.get("categories").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        requested.push(s.to_owned());
                    }
                }
            }
            for key in ["category", "namespace"] {
                if let Some(s) = args.get(key).and_then(Value::as_str) {
                    requested.push(s.to_owned());
                }
            }
            if requested.is_empty() {
                let available: Vec<Value> = self
                    .catalog
                    .available_categories(sandbox_enabled, allowed_set.as_ref())
                    .into_iter()
                    .map(|(cat, desc, count)| {
                        json!({
                            "category": cat,
                            "description": desc,
                            "toolCount": count,
                        })
                    })
                    .collect();
                return Ok(ToolExecutionOutput::text(
                    json!({
                        "ok": false,
                        "error": "Provide at least one category name in 'categories'",
                        "availableCategories": available,
                    })
                    .to_string(),
                ));
            }

            let (unlocked, not_found) =
                self.catalog
                    .discover_categories(&requested, sandbox_enabled, allowed_set.as_ref());
            let unlocked_json: Vec<Value> = unlocked
                .into_iter()
                .map(|(cat, tools)| {
                    json!({
                        "category": cat,
                        "tools": tools
                            .into_iter()
                            .map(|(name, summary)| json!({ "name": name, "summary": summary }))
                            .collect::<Vec<_>>(),
                    })
                })
                .collect();
            let remaining = self
                .catalog
                .undiscovered_category_names(sandbox_enabled, allowed_set.as_ref());
            let mut resp = json!({
                "ok": !unlocked_json.is_empty(),
                "unlocked": unlocked_json,
                "remainingCategories": remaining,
                "note": "Full JSON parameter schemas for unlocked tools are now available in the next step.",
            });
            if !not_found.is_empty() {
                resp["notFound"] = json!(not_found);
            }
            return Ok(ToolExecutionOutput::text(resp.to_string()));
        }

        if let Some(custom) = &self.custom_tools
            && let Some(custom_out) = custom
                .handle_tool_rich(
                    call_id,
                    tool_name,
                    args,
                    cfg,
                    self.sandbox.as_ref(),
                    sandbox_handle,
                )
                .await?
        {
            return Ok(custom_out);
        }

        if tool_name == "SendToUser" {
            return Err(CoreError::unavailable(
                "send_to_user_not_bound",
                "SendToUser is not bound to a delivery channel handler in this turn",
            ));
        }

        if tool_name == "WebFetch" {
            return self.execute_web_fetch(args).await;
        }

        if tool_name == "WebSearch" {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::validation(
                        "invalid_tool_args",
                        "WebSearch requires non-empty 'query'",
                    )
                })?;
            let max_results = args
                .get("maxResults")
                .and_then(|v| v.as_u64())
                .unwrap_or(5)
                .clamp(1, 20) as usize;
            let Some(provider) = &self.web_search else {
                return Err(CoreError::unavailable(
                    "not_configured",
                    "WebSearch provider is not configured on this worker",
                ));
            };
            return provider
                .search(query, max_results)
                .await
                .map(ToolExecutionOutput::text);
        }

        if let Some(bridge) = &self.plugin_tools
            && let Some(plugin_out) = bridge
                .execute_plugin_tool(call_id, tool_name, args, cfg)
                .await?
        {
            return Ok(ToolExecutionOutput::text(plugin_out));
        }

        // Sandbox primitives routed through `SandboxExecutionDriver` (ZERO LLM keys passed!)
        let handle = sandbox_handle.ok_or_else(|| {
            CoreError::forbidden(
                "sandbox_handle_missing",
                format!("Tool '{tool_name}' requires an active sandbox handle"),
            )
        })?;

        match tool_name {
            "Shell" => {
                let command = args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        CoreError::validation("invalid_tool_args", "Shell requires 'command'")
                    })?;
                let resp = self
                    .sandbox
                    .execute_command(
                        handle,
                        &SandboxExecRequest {
                            bot_id: cfg.bot_id.clone(),
                            run_id: Some(cfg.run_id.to_string()),
                            command: command.to_owned(),
                            cwd: args.get("cwd").and_then(|v| v.as_str()).map(str::to_owned),
                            timeout_ms: args.get("timeoutMs").and_then(|v| v.as_u64()),
                        },
                    )
                    .await?;
                Ok(ToolExecutionOutput::text(
                    serde_json::to_string(&resp).unwrap_or(resp.stdout),
                ))
            }
            "ReadFile" => {
                let path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
                    CoreError::validation("invalid_tool_args", "ReadFile requires 'path'")
                })?;
                let res = self
                    .sandbox
                    .fs_op(
                        handle,
                        &SandboxFsOp::ReadFile {
                            path: path.to_owned(),
                        },
                    )
                    .await?;
                if res.ok {
                    if let Some(b64) = res.content_base64.as_deref() {
                        let bytes = B64.decode(b64.trim()).map_err(|e| {
                            CoreError::unavailable(
                                "read_file_decode_failed",
                                format!("Failed decoding sandbox image bytes: {e}"),
                            )
                        })?;
                        return format_inspected_image_output(
                            &format!("Read image file: {path}"),
                            &bytes,
                        );
                    }
                    Ok(ToolExecutionOutput::text(res.content.unwrap_or_default()))
                } else {
                    let err_text = res.error.unwrap_or_else(|| "ReadFile failed".to_owned());
                    // Fallback for older remote `botseat-computer` containers whose `ReadFile`
                    // still calls `fs::read_to_string` on binary image files.
                    if err_text.contains("valid UTF-8")
                        && let Ok(bytes) =
                            read_sandbox_binary_via_shell(self.sandbox.as_ref(), handle, cfg, path)
                                .await
                        && sniff_avatar_image(&bytes).is_some_and(|f| f.is_raster())
                    {
                        return format_inspected_image_output(
                            &format!("Read image file: {path}"),
                            &bytes,
                        );
                    }
                    Err(CoreError::unavailable("read_file_failed", err_text))
                }
            }
            "WriteFile" => {
                let path = args.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
                    CoreError::validation("invalid_tool_args", "WriteFile requires 'path'")
                })?;
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let res = self
                    .sandbox
                    .fs_op(
                        handle,
                        &SandboxFsOp::WriteFile {
                            path: path.to_owned(),
                            content: content.to_owned(),
                        },
                    )
                    .await?;
                if res.ok {
                    Ok(ToolExecutionOutput::text(format!("Wrote '{path}'")))
                } else {
                    Err(CoreError::unavailable(
                        "write_file_failed",
                        res.error.unwrap_or_else(|| "WriteFile failed".to_owned()),
                    ))
                }
            }
            "ListDir" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let res = self
                    .sandbox
                    .fs_op(
                        handle,
                        &SandboxFsOp::ListDir {
                            path: path.to_owned(),
                        },
                    )
                    .await?;
                if res.ok {
                    Ok(ToolExecutionOutput::text(res.entries.join("\n")))
                } else {
                    Err(CoreError::unavailable(
                        "list_dir_failed",
                        res.error.unwrap_or_else(|| "ListDir failed".to_owned()),
                    ))
                }
            }
            "Screenshot" => {
                let png = self.sandbox.screen_screenshot(handle).await?;
                format_inspected_image_output("Captured cloud computer desktop screenshot", &png)
            }
            "Computer" => {
                let is_pure_screenshot = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .is_some_and(|a| a == "screenshot")
                    && args.get("actions").is_none();
                if !is_pure_screenshot {
                    let _ = self.sandbox.screen_actions(handle, args).await?;
                    // Brief settle delay matching OutcomeGo (500ms) so UI animations/menus paint
                    // before capturing the updated desktop screenshot.
                    let final_action = args
                        .get("actions")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| arr.last())
                        .and_then(|item| item.get("action"))
                        .and_then(|v| v.as_str())
                        .or_else(|| args.get("action").and_then(|v| v.as_str()));
                    if !matches!(final_action, Some("wait" | "screenshot")) {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
                let png = self.sandbox.screen_screenshot(handle).await?;
                format_inspected_image_output(
                    "Executed desktop action(s) and captured updated desktop screenshot",
                    &png,
                )
            }
            name if name.starts_with("browser_") => {
                let out = self.sandbox.browser_call(handle, name, args).await?;
                if name == "browser_take_screenshot" {
                    let b64_opt = out
                        .get("data")
                        .and_then(|d| d.get("data").or_else(|| d.get("base64")))
                        .or_else(|| out.get("base64"))
                        .and_then(|v| v.as_str());
                    if let Some(b64) = b64_opt
                        && let Ok(bytes) = B64.decode(b64.trim())
                        && !bytes.is_empty()
                    {
                        return format_inspected_image_output(
                            "Captured sandbox browser screenshot",
                            &bytes,
                        );
                    }
                }
                Ok(ToolExecutionOutput::text(out.to_string()))
            }
            other => Err(CoreError::validation(
                "unknown_tool",
                format!("Unsupported tool '{other}'"),
            )),
        }
    }

    async fn execute_web_fetch(&self, args: &Value) -> Result<ToolExecutionOutput, CoreError> {
        let raw_url = args
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CoreError::validation("invalid_tool_args", "WebFetch requires 'url'"))?;
        let parsed = reqwest::Url::parse(raw_url).map_err(|e| {
            CoreError::validation(
                "invalid_url",
                format!("Invalid WebFetch URL '{raw_url}': {e}"),
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(CoreError::validation(
                "unsupported_url_scheme",
                format!(
                    "WebFetch only permits http/https URLs (got '{}')",
                    parsed.scheme()
                ),
            ));
        }

        let mut resp = self
            .http
            .get(parsed)
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml,image/avif,image/webp,image/png,image/jpeg,image/gif,*/*;q=0.8",
            )
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable("web_fetch_failed", format!("WebFetch request failed: {e}"))
            })?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.starts_with("image/")
            && resp
                .content_length()
                .is_some_and(|n| n > MAX_AVATAR_BYTES as u64)
        {
            return Err(CoreError::validation(
                "image_too_large",
                "Fetched image exceeds the 5 MiB limit",
            ));
        }

        // Stream response bounded to MAX_AVATAR_BYTES + 1 so large remote bodies cannot exhaust memory.
        let mut bytes = Vec::new();
        let mut exceeded_avatar_cap = false;
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            CoreError::unavailable(
                "web_fetch_read_failed",
                format!("WebFetch body read failed: {e}"),
            )
        })? {
            if bytes.len() + chunk.len() > MAX_AVATAR_BYTES {
                let remaining = MAX_AVATAR_BYTES.saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..remaining]);
                exceeded_avatar_cap = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }

        if !status.is_success() {
            let slice = &bytes[..bytes.len().min(4096)];
            let body = String::from_utf8_lossy(slice);
            return Err(CoreError::unavailable(
                "web_fetch_http_error",
                format!("WebFetch returned HTTP {}: {}", status.as_u16(), body),
            ));
        }

        // Return raster images inline so vision models can visually inspect them (e.g. before cropping an avatar).
        if sniff_avatar_image(&bytes).is_some_and(|f| f.is_raster()) {
            if exceeded_avatar_cap {
                return Err(CoreError::validation(
                    "image_too_large",
                    "Fetched image exceeds the 5 MiB limit",
                ));
            }
            return format_inspected_image_output(&format!("Fetched image URL: {raw_url}"), &bytes);
        }

        let truncated = exceeded_avatar_cap || bytes.len() > WEB_FETCH_MAX_BYTES;
        let slice = if bytes.len() > WEB_FETCH_MAX_BYTES {
            &bytes[..WEB_FETCH_MAX_BYTES]
        } else {
            &bytes[..]
        };
        let body = String::from_utf8_lossy(slice);
        if truncated {
            Ok(ToolExecutionOutput::text(format!(
                "{body}\n...[truncated to {WEB_FETCH_MAX_BYTES} bytes]"
            )))
        } else {
            Ok(ToolExecutionOutput::text(body.into_owned()))
        }
    }

    /// Update the live item inserted before a tool call, or insert a fresh one if that failed.
    async fn settle_run_item(
        &self,
        live_item_id: Option<Uuid>,
        run_id: Uuid,
        sequence: i32,
        kind: RunItemKind,
        status: &str,
        payload: Value,
    ) {
        if let (Some(pool), Some(item_id)) = (&self.pool, live_item_id) {
            match RuntimeRepo::new(pool.clone())
                .update_run_item(item_id, status, &payload)
                .await
            {
                Ok(true) => return,
                Ok(false) => {}
                Err(err) => {
                    warn!(run_id = %run_id, sequence, error = %err, "Failed to settle run_item");
                }
            }
        }
        self.persist_run_item(run_id, sequence, kind, status, payload)
            .await;
    }

    async fn persist_run_item(
        &self,
        run_id: Uuid,
        sequence: i32,
        kind: RunItemKind,
        status: &str,
        payload: Value,
    ) -> Option<Uuid> {
        let Some(pool) = &self.pool else {
            return None;
        };
        let now = Utc::now();
        let item = RunItem {
            id: new_uuid_v7(),
            run_id,
            sequence,
            kind,
            status: status.to_owned(),
            payload,
            created_at: now,
            updated_at: now,
        };
        let item_id = item.id;
        if let Err(err) = RuntimeRepo::new(pool.clone()).insert_run_item(&item).await {
            warn!(
                run_id = %run_id,
                sequence,
                kind = kind.as_str(),
                error = %err,
                "Failed to persist run_item to PostgreSQL"
            );
            return None;
        }
        Some(item_id)
    }

    async fn finish_with_checkpoint(
        &self,
        cfg: &AgentTurnConfig,
        sandbox_handle: Option<&SandboxInstanceHandle>,
        home_store: Option<(&AgentHomeStore, &Path)>,
        mut outcome: AgentTurnOutcome,
    ) -> Result<AgentTurnOutcome, CoreError> {
        if let Some((store, workspace_dir)) = home_store {
            let cp = if let Some(handle) = sandbox_handle {
                self.sandbox
                    .export_workspace(handle, workspace_dir, store)
                    .await?
            } else {
                store.save_checkpoint(&cfg.bot_id, workspace_dir)?
            };
            outcome.workspace_revision = Some(cp.revision);
        }
        Ok(outcome)
    }
}

/// Tool arguments as recorded in `run_items.payload.arguments` for the activity log; very large
/// argument objects (e.g. whole-file writes) are stored as a truncated JSON string.
fn run_item_arguments(args: &Value) -> Value {
    const MAX_LOGGED_ARG_CHARS: usize = 16_000;
    let text = args.to_string();
    if text.len() <= MAX_LOGGED_ARG_CHARS {
        return args.clone();
    }
    let mut cut = MAX_LOGGED_ARG_CHARS;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    Value::String(format!("{}…", &text[..cut]))
}

fn format_inspected_image_output(
    label: &str,
    bytes: &[u8],
) -> Result<ToolExecutionOutput, CoreError> {
    let info = inspect_image_for_vision(bytes)?;
    let dims = match (info.width, info.height) {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "unknown dimensions".to_owned(),
    };
    let text = format!(
        "{label} ({}, {dims}, {} bytes)",
        info.mime_type, info.byte_len
    );
    Ok(ToolExecutionOutput {
        text,
        images: info.preview_image.into_iter().collect(),
    })
}

fn shell_single_quote(input: &str) -> String {
    format!("'{}'", input.replace('\'', "'\\''"))
}

/// Keep inline images only on the most recent `max_tool_messages` tool responses so multi-step
/// image searches do not resend stale base64 previews on every turn step.
fn prune_older_tool_images(messages: &mut [AgentTurnMessage], max_tool_messages: usize) {
    let mut kept = 0usize;
    for msg in messages.iter_mut().rev() {
        if msg.role == "tool" && !msg.images.is_empty() {
            kept += 1;
            if kept > max_tool_messages {
                msg.images.clear();
            }
        }
    }
}

async fn read_sandbox_binary_via_shell(
    sandbox: &dyn SandboxExecutionDriver,
    handle: &SandboxInstanceHandle,
    cfg: &AgentTurnConfig,
    path: &str,
) -> Result<Vec<u8>, CoreError> {
    // Legacy `botseat-computer` PTY shell output is capped at 2 MiB; base64 expands bytes by 4/3,
    // so keep shell-fallback reads under 1.4 MiB to guarantee no silent mid-stream truncation.
    const SHELL_FALLBACK_MAX_BYTES: usize = 1_400_000;
    let quoted = shell_single_quote(path);
    let cmd = format!(
        "size=$(wc -c < {quoted}) && \
         if [ \"$size\" -le 0 ]; then echo 'empty_file' >&2; exit 2; fi && \
         if [ \"$size\" -gt {SHELL_FALLBACK_MAX_BYTES} ]; then echo 'exceeds_legacy_shell_limit' >&2; exit 3; fi && \
         base64 < {quoted} | tr -d '\\r\\n'"
    );
    let resp = sandbox
        .execute_command(
            handle,
            &SandboxExecRequest {
                bot_id: cfg.bot_id.clone(),
                run_id: Some(cfg.run_id.to_string()),
                command: cmd,
                cwd: None,
                timeout_ms: Some(15_000),
            },
        )
        .await?;
    if resp.exit_code.unwrap_or(-1) != 0 {
        let stderr = resp.stderr.trim();
        let detail = if stderr.contains("exceeds_legacy_shell_limit") {
            format!(
                "Image '{path}' exceeds 1.4 MiB on a legacy sandbox container; resize/compress it (e.g. with ffmpeg/convert) or rebuild botseat-computer to read up to 5 MiB natively"
            )
        } else if stderr.is_empty() {
            format!("failed reading '{path}' from sandbox")
        } else {
            stderr.to_owned()
        };
        return Err(CoreError::validation("sandbox_file_read_failed", detail));
    }
    let b64 = resp.stdout.trim();
    let bytes = B64.decode(b64).map_err(|e| {
        CoreError::unavailable(
            "sandbox_file_decode_failed",
            format!("Failed decoding base64 bytes for '{path}': {e}"),
        )
    })?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return Err(CoreError::validation(
            "invalid_avatar",
            "Image must be non-empty and under 5 MiB",
        ));
    }
    Ok(bytes)
}

/// Read raw file bytes (binary image or text/SVG) from the active sandbox workspace, with
/// automatic `Shell` `base64` fallback when talking to an older remote `botseat-computer`.
pub async fn read_sandbox_binary_file(
    sandbox: &dyn SandboxExecutionDriver,
    handle: &SandboxInstanceHandle,
    cfg: &AgentTurnConfig,
    path: &str,
) -> Result<Vec<u8>, CoreError> {
    let res = sandbox
        .fs_op(
            handle,
            &SandboxFsOp::ReadFile {
                path: path.to_owned(),
            },
        )
        .await?;
    if res.ok {
        if let Some(b64) = res.content_base64.as_deref() {
            return B64.decode(b64.trim()).map_err(|e| {
                CoreError::unavailable(
                    "sandbox_file_decode_failed",
                    format!("Failed decoding sandbox image bytes: {e}"),
                )
            });
        }
        if let Some(content) = res.content {
            return Ok(content.into_bytes());
        }
    }
    let err_text = res.error.unwrap_or_else(|| "ReadFile failed".to_owned());
    if err_text.contains("valid UTF-8") {
        return read_sandbox_binary_via_shell(sandbox, handle, cfg, path).await;
    }
    Err(CoreError::validation(
        "sandbox_file_read_failed",
        format!("Could not read '{path}' from sandbox: {err_text}"),
    ))
}

fn is_length_finish_reason(reason: Option<&str>) -> bool {
    let Some(r) = reason else {
        return false;
    };
    matches!(
        r.trim().to_ascii_lowercase().as_str(),
        "length" | "max_tokens" | "max_output_tokens"
    )
}

#[cfg(test)]
mod avatar_vision_tests {
    use super::*;
    use std::sync::Mutex;

    use crate::sandbox::{LocalVmConfig, LocalVmDriver};

    struct InspectingModel {
        calls: Mutex<Vec<Vec<AgentTurnMessage>>>,
    }

    #[async_trait]
    impl ModelTurnProvider for InspectingModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            let mut guard = self.calls.lock().unwrap();
            let turn = guard.len();
            guard.push(input.messages.clone());
            if turn == 0 {
                Ok(ModelTurnOutput {
                    tool_calls: vec![ModelToolCall {
                        call_id: "call_read_img".to_owned(),
                        tool_name: "ReadFile".to_owned(),
                        arguments: json!({ "path": "coach.png" }),
                    }],
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                })
            } else {
                Ok(ModelTurnOutput {
                    assistant_text: Some("Saw the image clearly.".to_owned()),
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                })
            }
        }
    }

    #[tokio::test]
    async fn read_file_returns_inline_image_and_dimensions_for_png() {
        let dir = tempfile::tempdir().unwrap();
        let driver = Arc::new(LocalVmDriver::new(LocalVmConfig {
            workspace_root: dir.path().to_path_buf(),
            ..LocalVmConfig::default()
        }));
        let handle = SandboxInstanceHandle {
            provider_kind: botseat_core::SandboxProviderKind::LocalVm,
            bot_id: "bot-img".to_owned(),
            provider_ref: "local-test".to_owned(),
            endpoint_url: None,
            workspace_revision: 0,
        };
        let bot_dir = dir.path().join("bot-img");
        std::fs::create_dir_all(&bot_dir).unwrap();
        // Valid 1x1 PNG
        let tiny_png = B64
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        std::fs::write(bot_dir.join("coach.png"), &tiny_png).unwrap();

        let model = Arc::new(InspectingModel {
            calls: Mutex::new(Vec::new()),
        });
        let mut agent_loop = NativeAgentLoop::new(model.clone(), driver);
        let cfg = AgentTurnConfig {
            bot_id: "bot-img".to_owned(),
            ..AgentTurnConfig::default()
        };

        let out = agent_loop
            .run_turn(
                &cfg,
                "Inspect coach.png",
                Some(&handle),
                None,
                CancellationToken::new(),
            )
            .await
            .expect("turn succeeds");
        assert_eq!(out.final_text, "Saw the image clearly.");

        let recorded = model.calls.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        let tool_msg = recorded[1]
            .iter()
            .find(|m| m.role == "tool")
            .expect("tool result message");
        assert!(tool_msg.content.contains("1x1"));
        assert!(tool_msg.content.contains("image/png"));
        assert_eq!(tool_msg.images.len(), 1);
        assert_eq!(tool_msg.images[0].mime_type, "image/png");
    }

    struct LazyDisclosureModel {
        seen_tool_names: Mutex<Vec<Vec<String>>>,
    }

    #[async_trait]
    impl ModelTurnProvider for LazyDisclosureModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            let mut guard = self.seen_tool_names.lock().unwrap();
            let step = guard.len();
            guard.push(
                input
                    .available_tools
                    .iter()
                    .map(|t| t.name.clone())
                    .collect(),
            );
            match step {
                0 => Ok(ModelTurnOutput {
                    tool_calls: vec![ModelToolCall {
                        call_id: "call_disc_1".to_owned(),
                        tool_name: DISCOVER_TOOLS_NAME.to_owned(),
                        arguments: json!({ "categories": ["workspace_admin"] }),
                    }],
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                }),
                1 => Ok(ModelTurnOutput {
                    tool_calls: vec![ModelToolCall {
                        call_id: "call_usage_1".to_owned(),
                        tool_name: "GetTokenUsage".to_owned(),
                        arguments: json!({ "period": "today" }),
                    }],
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                }),
                _ => Ok(ModelTurnOutput {
                    assistant_text: Some("Today's total usage is 4200 tokens.".to_owned()),
                    estimated_tokens_used: 32,
                    ..ModelTurnOutput::default()
                }),
            }
        }
    }

    struct MockUsageCustomHandler;

    #[async_trait]
    impl CustomToolHandler for MockUsageCustomHandler {
        fn extra_tools(&self) -> Vec<ToolDescriptor> {
            Vec::new()
        }

        async fn handle_tool(
            &self,
            _call_id: &str,
            tool_name: &str,
            args: &Value,
            _cfg: &AgentTurnConfig,
        ) -> Result<Option<String>, CoreError> {
            if tool_name == "GetTokenUsage" {
                return Ok(Some(
                    json!({
                        "ok": true,
                        "period": args.get("period").and_then(Value::as_str).unwrap_or("30d"),
                        "summary": { "totalTokens": 4200 }
                    })
                    .to_string(),
                ));
            }
            Ok(None)
        }
    }

    #[tokio::test]
    async fn progressive_disclosure_unlocks_requested_category_on_demand_preserving_prefix() {
        let model = Arc::new(LazyDisclosureModel {
            seen_tool_names: Mutex::new(Vec::new()),
        });
        let mut agent_loop =
            NativeAgentLoop::new(model.clone(), Arc::new(crate::sandbox::NoneDriver))
                .with_custom_tool_handler(Arc::new(MockUsageCustomHandler));

        agent_loop.catalog_mut().register_lazy_category(
            "workspace_admin",
            "Manage bots and query workspace token usage.",
            vec![ToolDescriptor {
                name: "GetTokenUsage".to_owned(),
                namespace: "admin".to_owned(),
                description: "Query real workspace token usage.".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": { "period": { "type": "string" } }
                }),
                requires_sandbox: false,
                untrusted_output: false,
            }],
        );
        agent_loop.catalog_mut().register_lazy_category(
            "profile_config",
            "Update bot profile and avatar.",
            vec![ToolDescriptor {
                name: "UpdateAvatar".to_owned(),
                namespace: "profile".to_owned(),
                description: "Update avatar photo.".to_owned(),
                parameters: json!({ "type": "object", "properties": {} }),
                requires_sandbox: false,
                untrusted_output: false,
            }],
        );

        let out = agent_loop
            .run_turn(
                &AgentTurnConfig::default(),
                "Analyze today's token usage",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect("multi-step progressive disclosure turn succeeds");
        assert_eq!(out.final_text, "Today's total usage is 4200 tokens.");
        assert_eq!(out.steps_executed, 3);

        let seen = model.seen_tool_names.lock().unwrap();
        assert_eq!(seen.len(), 3);
        // Step 1: only core tools + DiscoverTools (no GetTokenUsage, no UpdateAvatar, no browser_*)
        assert!(seen[0].iter().any(|t| t == DISCOVER_TOOLS_NAME));
        assert!(!seen[0].iter().any(|t| t == "GetTokenUsage"));
        assert!(!seen[0].iter().any(|t| t == "UpdateAvatar"));
        assert!(!seen[0].iter().any(|t| t == "browser_navigate"));

        // Step 2: prefix identical for Prompt Cache stability, with GetTokenUsage appended at end
        assert_eq!(&seen[1][..seen[0].len()], &seen[0][..]);
        assert!(seen[1].iter().any(|t| t == "GetTokenUsage"));
        assert!(!seen[1].iter().any(|t| t == "UpdateAvatar"));
    }

    #[test]
    fn dynamic_tool_catalog_hides_discover_tools_when_no_lazy_categories_eligible() {
        let mut catalog = DynamicToolCatalog::with_defaults();
        // With sandbox disabled, default `browser` lazy category has 0 eligible tools -> no DiscoverTools
        let no_sandbox = catalog.visible_tools(false);
        assert!(!no_sandbox.iter().any(|t| t.name == DISCOVER_TOOLS_NAME));
        assert!(!no_sandbox.iter().any(|t| t.name == "browser_navigate"));

        // With sandbox enabled, `browser` is lazy: Shell/ReadFile stay direct, browser_* stays hidden until discovered
        let with_sandbox = catalog.visible_tools(true);
        assert!(with_sandbox.iter().any(|t| t.name == "Shell"));
        assert!(with_sandbox.iter().any(|t| t.name == DISCOVER_TOOLS_NAME));
        assert!(!with_sandbox.iter().any(|t| t.name == "browser_navigate"));

        let (unlocked, not_found) =
            catalog.discover_categories(&["browser".to_owned()], true, None);
        assert!(not_found.is_empty());
        assert_eq!(unlocked.len(), 1);
        assert_eq!(unlocked[0].1.len(), 18);
        assert!(
            catalog
                .visible_tools(true)
                .iter()
                .any(|t| t.name == "browser_navigate")
        );
        assert!(
            catalog
                .visible_tools(true)
                .iter()
                .any(|t| t.name == "browser_run_code")
        );

        let (desktop_unlocked, desktop_nf) =
            catalog.discover_categories(&["desktop".to_owned()], true, None);
        assert!(desktop_nf.is_empty());
        assert_eq!(desktop_unlocked.len(), 1);
        assert_eq!(desktop_unlocked[0].1.len(), 2);
        assert!(
            catalog
                .visible_tools(true)
                .iter()
                .any(|t| t.name == "Computer")
        );
        assert!(
            catalog
                .visible_tools(true)
                .iter()
                .any(|t| t.name == "Screenshot")
        );

        // allowed_tools filtering preserves DiscoverTools only when an allowed tool sits in a lazy category
        let mut allowed_only_shell = BTreeSet::new();
        allowed_only_shell.insert("Shell".to_owned());
        let restricted = catalog.visible_tools_filtered(true, Some(&allowed_only_shell));
        assert_eq!(restricted.len(), 1);
        assert_eq!(restricted[0].name, "Shell");
    }

    struct SequenceModel {
        outputs: Mutex<std::collections::VecDeque<ModelTurnOutput>>,
        seen_max_output_tokens: Mutex<Vec<Option<u32>>>,
    }

    #[async_trait]
    impl ModelTurnProvider for SequenceModel {
        async fn next_turn(&self, input: &ModelTurnInput) -> Result<ModelTurnOutput, CoreError> {
            self.seen_max_output_tokens
                .lock()
                .unwrap()
                .push(input.max_output_tokens);
            let next = self.outputs.lock().unwrap().pop_front().unwrap_or_default();
            Ok(next)
        }
    }

    #[tokio::test]
    async fn default_config_defers_max_output_tokens_and_retries_length_truncated_empty_turn() {
        let model = Arc::new(SequenceModel {
            outputs: Mutex::new(std::collections::VecDeque::from([
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 8192,
                    finish_reason: Some("length".to_owned()),
                },
                ModelTurnOutput {
                    assistant_text: Some("Recovered after concise retry.".to_owned()),
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 120,
                    finish_reason: Some("stop".to_owned()),
                },
            ])),
            seen_max_output_tokens: Mutex::new(Vec::new()),
        });

        let mut agent_loop =
            NativeAgentLoop::new(model.clone(), Arc::new(crate::sandbox::NoneDriver));
        let out = agent_loop
            .run_turn(
                &AgentTurnConfig::default(),
                "Beautify the Word report",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect("retry should recover");
        assert_eq!(out.final_text, "Recovered after concise retry.");
        assert_eq!(out.steps_executed, 2);
        assert_eq!(
            *model.seen_max_output_tokens.lock().unwrap(),
            vec![None, None]
        );
    }

    #[tokio::test]
    async fn repeated_length_truncated_empty_turn_returns_explicit_error() {
        let model = Arc::new(SequenceModel {
            outputs: Mutex::new(std::collections::VecDeque::from([
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 8192,
                    finish_reason: Some("length".to_owned()),
                },
                ModelTurnOutput {
                    assistant_text: None,
                    tool_calls: Vec::new(),
                    waiting_for_user_input: false,
                    estimated_tokens_used: 8192,
                    finish_reason: Some("length".to_owned()),
                },
            ])),
            seen_max_output_tokens: Mutex::new(Vec::new()),
        });

        let mut agent_loop =
            NativeAgentLoop::new(model.clone(), Arc::new(crate::sandbox::NoneDriver));
        let err = agent_loop
            .run_turn(
                &AgentTurnConfig::default(),
                "Beautify the Word report",
                None,
                None,
                CancellationToken::new(),
            )
            .await
            .expect_err("repeated truncated empty turn must fail");
        assert_eq!(err.code(), "model_output_truncated");
    }
}
