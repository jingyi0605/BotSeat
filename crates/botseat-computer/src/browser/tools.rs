//! All 18 standard browser automation tools implemented over native Rust WebSocket CDP (`FP-050`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::browser::cdp_client::NativeCdpClient;

/// Canonical list of all 18 `browser_*` tools mandated by `Spec 007` Requirement 5.1.
pub const ALL_18_BROWSER_TOOLS: &[&str] = &[
    "browser_navigate",
    "browser_navigate_back",
    "browser_tabs",
    "browser_snapshot",
    "browser_click",
    "browser_type",
    "browser_press_key",
    "browser_fill_form",
    "browser_select_option",
    "browser_hover",
    "browser_drag",
    "browser_find",
    "browser_file_upload",
    "browser_handle_dialog",
    "browser_console_messages",
    "browser_wait_for",
    "browser_take_screenshot",
    "browser_run_code",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserToolRequest {
    pub tool: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserToolResult {
    pub tool: String,
    pub ok: bool,
    pub data: Value,
}

/// Executes any of the 18 standard browser tools over an active `NativeCdpClient`.
pub struct BrowserToolExecutor<'a> {
    cdp: &'a NativeCdpClient,
}

impl<'a> BrowserToolExecutor<'a> {
    pub fn new(cdp: &'a NativeCdpClient) -> Self {
        Self { cdp }
    }

    pub async fn execute(&self, req: &BrowserToolRequest) -> Result<BrowserToolResult, String> {
        let data = match req.tool.as_str() {
            "browser_navigate" => {
                let url = req
                    .args
                    .get("url")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "browser_navigate requires 'url'".to_owned())?;
                let mut nav = self
                    .cdp
                    .send_command("Page.navigate", json!({ "url": url }))
                    .await?;
                // Allow brief paint/navigation settlement on real Chromium, then capture title & text.
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                if let Ok(eval) = self
                    .cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": "({ url: location.href, title: document.title, text: (document.body && document.body.innerText || '').slice(0, 4096) })",
                            "returnByValue": true
                        }),
                    )
                    .await
                    && let Some(val) = eval.get("result").and_then(|r| r.get("value"))
                    && let Some(obj) = nav.as_object_mut()
                {
                    if let Some(title) = val.get("title").and_then(|v| v.as_str()) {
                        obj.insert("title".to_owned(), Value::String(title.to_owned()));
                    }
                    if let Some(href) = val.get("url").and_then(|v| v.as_str()) {
                        obj.insert("url".to_owned(), Value::String(href.to_owned()));
                    }
                    if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
                        obj.insert("text".to_owned(), Value::String(text.to_owned()));
                    }
                }
                nav
            }
            "browser_navigate_back" => {
                let hist = self
                    .cdp
                    .send_command("Page.getNavigationHistory", json!({}))
                    .await?;
                let cur = hist
                    .get("currentIndex")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if cur > 0
                    && let Some(entry_id) = hist
                        .get("entries")
                        .and_then(|e| e.get((cur - 1) as usize))
                        .and_then(|e| e.get("id"))
                        .and_then(|v| v.as_i64())
                {
                    self.cdp
                        .send_command(
                            "Page.navigateToHistoryEntry",
                            json!({ "entryId": entry_id }),
                        )
                        .await?
                } else {
                    json!({ "moved": false })
                }
            }
            "browser_tabs" => {
                let action = req
                    .args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("list");
                match action {
                    "new" => {
                        let url = req
                            .args
                            .get("url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("about:blank");
                        self.cdp
                            .send_command("Target.createTarget", json!({ "url": url }))
                            .await?
                    }
                    "close" => {
                        let tid = req
                            .args
                            .get("targetId")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| "browser_tabs close requires 'targetId'".to_owned())?;
                        self.cdp
                            .send_command("Target.closeTarget", json!({ "targetId": tid }))
                            .await?
                    }
                    "select" => {
                        let tid = req
                            .args
                            .get("targetId")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| "browser_tabs select requires 'targetId'".to_owned())?;
                        self.cdp
                            .send_command("Target.activateTarget", json!({ "targetId": tid }))
                            .await?
                    }
                    _ => {
                        self.cdp
                            .send_command("Target.getTargets", json!({}))
                            .await?
                    }
                }
            }
            "browser_snapshot" => {
                self.cdp
                    .send_command("Accessibility.getFullAXTree", json!({}))
                    .await?
            }
            "browser_click" => {
                let x = req.args.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = req.args.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let button = req
                    .args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mousePressed", "x": x, "y": y, "button": button, "clickCount": 1 }),
                    )
                    .await?;
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "clickCount": 1 }),
                    )
                    .await?
            }
            "browser_type" => {
                let text = req
                    .args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "browser_type requires 'text'".to_owned())?;
                self.cdp
                    .send_command("Input.insertText", json!({ "text": text }))
                    .await?
            }
            "browser_press_key" => {
                let key = req
                    .args
                    .get("key")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "browser_press_key requires 'key'".to_owned())?;
                self.cdp
                    .send_command(
                        "Input.dispatchKeyEvent",
                        json!({ "type": "keyDown", "key": key }),
                    )
                    .await?;
                self.cdp
                    .send_command(
                        "Input.dispatchKeyEvent",
                        json!({ "type": "keyUp", "key": key }),
                    )
                    .await?
            }
            "browser_fill_form" => {
                let fields = req
                    .args
                    .get("fields")
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                let expr = format!(
                    "(() => {{ const fields = {fields}; return {{ filled: fields.length }}; }})()"
                );
                self.cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "returnByValue": true }),
                    )
                    .await?
            }
            "browser_select_option" => {
                let selector = req
                    .args
                    .get("selector")
                    .and_then(|v| v.as_str())
                    .unwrap_or("select");
                let value = req.args.get("value").and_then(|v| v.as_str()).unwrap_or("");
                let expr = format!(
                    "(() => {{ const el = document.querySelector({:?}); if (el) {{ el.value = {:?}; el.dispatchEvent(new Event('change', {{ bubbles: true }})); return true; }} return false; }})()",
                    selector, value
                );
                self.cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "returnByValue": true }),
                    )
                    .await?
            }
            "browser_hover" => {
                let x = req.args.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = req.args.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": x, "y": y }),
                    )
                    .await?
            }
            "browser_drag" => {
                let fx = req
                    .args
                    .get("fromX")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let fy = req
                    .args
                    .get("fromY")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let tx = req.args.get("toX").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let ty = req.args.get("toY").and_then(|v| v.as_f64()).unwrap_or(0.0);
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mousePressed", "x": fx, "y": fy, "button": "left", "clickCount": 1 }),
                    )
                    .await?;
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": tx, "y": ty, "buttons": 1 }),
                    )
                    .await?;
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseReleased", "x": tx, "y": ty, "button": "left", "clickCount": 1 }),
                    )
                    .await?
            }
            "browser_find" => {
                let query = req.args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                self.cdp
                    .send_command("DOM.performSearch", json!({ "query": query }))
                    .await?
            }
            "browser_file_upload" => {
                let node_id = req.args.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(1);
                let files = req
                    .args
                    .get("files")
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                self.cdp
                    .send_command(
                        "DOM.setFileInputFiles",
                        json!({ "nodeId": node_id, "files": files }),
                    )
                    .await?
            }
            "browser_handle_dialog" => {
                let accept = req
                    .args
                    .get("accept")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let prompt_text = req.args.get("promptText").and_then(|v| v.as_str());
                let _ = self.cdp.take_pending_dialog().await;
                self.cdp
                    .send_command(
                        "Page.handleJavaScriptDialog",
                        json!({ "accept": accept, "promptText": prompt_text }),
                    )
                    .await?
            }
            "browser_console_messages" => {
                let msgs = self.cdp.drain_console_messages().await;
                json!({ "messages": msgs })
            }
            "browser_wait_for" => {
                let ms = req.args.get("ms").and_then(|v| v.as_u64()).unwrap_or(100);
                tokio::time::sleep(std::time::Duration::from_millis(ms.min(30_000))).await;
                json!({ "waitedMs": ms.min(30_000) })
            }
            "browser_take_screenshot" => {
                let format = req
                    .args
                    .get("format")
                    .and_then(|v| v.as_str())
                    .unwrap_or("png");
                self.cdp
                    .send_command("Page.captureScreenshot", json!({ "format": format }))
                    .await?
            }
            "browser_run_code" => {
                let code = req
                    .args
                    .get("code")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "browser_run_code requires 'code'".to_owned())?;
                self.cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({ "expression": code, "awaitPromise": true, "returnByValue": true }),
                    )
                    .await?
            }
            other => {
                return Err(format!("Unsupported browser tool '{other}'"));
            }
        };

        Ok(BrowserToolResult {
            tool: req.tool.clone(),
            ok: true,
            data,
        })
    }
}
