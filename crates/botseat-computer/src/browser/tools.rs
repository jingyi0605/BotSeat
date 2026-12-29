//! All 18 standard browser automation tools implemented over native Rust WebSocket CDP (`FP-050`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::browser::cdp_client::NativeCdpClient;
use crate::browser::cdp_helpers::{
    build_find_elements_script, build_locate_target_script, build_run_code_expression,
    build_select_option_script, build_wait_for_check_script, extract_target_arg, parse_key_combo,
    parse_modifiers_bitmask, parse_numeric_node_id,
};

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

fn percent_encode_secret(input: &str, space_as_plus: bool, lowercase_hex: bool) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        if space_as_plus && b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if lowercase_hex {
            out.push_str(&format!("%{b:02x}"));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn html_encode_secret(input: &str, single_quote_entity: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str(single_quote_entity),
            other => out.push(other),
        }
    }
    out
}

fn secret_redaction_variants(secret: &str) -> Vec<String> {
    use base64::Engine as _;
    let mut variants = Vec::new();
    if secret.is_empty() {
        return variants;
    }
    let mut push_unique = |cand: String| {
        if !cand.is_empty() && !variants.contains(&cand) {
            variants.push(cand);
        }
    };
    push_unique(secret.to_owned());
    let dbg = format!("{secret:?}");
    if dbg.len() >= 2 && dbg.starts_with('"') && dbg.ends_with('"') {
        push_unique(dbg[1..dbg.len() - 1].to_owned());
    }
    if let Ok(json_s) = serde_json::to_string(secret)
        && json_s.len() >= 2
        && json_s.starts_with('"')
        && json_s.ends_with('"')
    {
        push_unique(json_s[1..json_s.len() - 1].to_owned());
    }
    push_unique(percent_encode_secret(secret, false, false));
    push_unique(percent_encode_secret(secret, false, true));
    push_unique(percent_encode_secret(secret, true, false));
    push_unique(percent_encode_secret(secret, true, true));
    push_unique(base64::engine::general_purpose::STANDARD.encode(secret.as_bytes()));
    push_unique(base64::engine::general_purpose::STANDARD_NO_PAD.encode(secret.as_bytes()));
    push_unique(base64::engine::general_purpose::URL_SAFE.encode(secret.as_bytes()));
    push_unique(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret.as_bytes()));
    push_unique(html_encode_secret(secret, "&#39;"));
    push_unique(html_encode_secret(secret, "&#x27;"));
    push_unique(html_encode_secret(secret, "&apos;"));
    variants
}

pub(crate) fn redact_secrets_in_str(input: &str, secrets: &[String]) -> String {
    let mut variants: Vec<String> = Vec::new();
    for s in secrets {
        for v in secret_redaction_variants(s) {
            if !variants.contains(&v) {
                variants.push(v);
            }
        }
    }
    // Replace longest encoded variants first so partial substrings never leave fragments behind.
    variants.sort_by_key(|b| std::cmp::Reverse(b.len()));
    let mut out = input.to_owned();
    for v in &variants {
        if !v.is_empty() {
            out = out.replace(v, "[REDACTED]");
        }
    }
    out
}

fn redact_secrets_in_value(val: &mut Value, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    match val {
        Value::String(s) => {
            *s = redact_secrets_in_str(s, secrets);
        }
        Value::Array(arr) => {
            for item in arr {
                redact_secrets_in_value(item, secrets);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                redact_secrets_in_value(v, secrets);
            }
        }
        _ => {}
    }
}

fn collect_secret_values(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = args.get("__secretValues").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str()
                && !s.is_empty()
            {
                out.push(s.to_owned());
            }
        }
    }
    if args
        .get("__secretFill")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        if let Some(t) = args.get("text").and_then(Value::as_str)
            && !t.is_empty()
            && !out.iter().any(|x| x == t)
        {
            out.push(t.to_owned());
        }
        if let Some(fields) = args.get("fields").and_then(Value::as_array) {
            for field in fields {
                if let Some(val) = field.get("value").and_then(Value::as_str)
                    && !val.is_empty()
                    && !out.iter().any(|x| x == val)
                {
                    out.push(val.to_owned());
                }
            }
        }
    }
    out
}

fn contains_credential_ref_marker(text: &str) -> bool {
    text.contains("$BOTSEAT_CREDENTIAL_")
        || text.contains("${BOTSEAT_CREDENTIAL_")
        || text.contains("$BOTSEAT_BITWARDEN_")
        || text.contains("${BOTSEAT_BITWARDEN_")
        || text.contains("$BOTSEAT_SECRET_")
        || text.contains("${BOTSEAT_SECRET_")
}

fn check_hostname_policy(args: &Value) -> Result<Option<String>, String> {
    let secret_fill = args
        .get("__secretFill")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let secret_fill_kind = args
        .get("__secretFillKind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("credential");
    let expected = args
        .get("__expectedHostname")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if secret_fill && secret_fill_kind != "process_secret" && expected.is_none() {
        return Err(
            "credential_hostname_missing: secret fill requires a non-empty approved target hostname"
                .to_owned(),
        );
    }
    Ok(expected)
}

fn verify_hostname_match(expected: &str, actual: &str) -> Result<(), String> {
    let actual_norm = actual.trim().trim_end_matches('.').to_ascii_lowercase();
    let expected_norm = expected.trim().trim_end_matches('.').to_ascii_lowercase();
    if expected_norm.is_empty() {
        return Err(
            "credential_hostname_missing: secret fill requires a non-empty approved target hostname"
                .to_owned(),
        );
    }
    if actual_norm.is_empty() || actual_norm != expected_norm {
        return Err(format!(
            "credential_hostname_mismatch: active page hostname '{actual_norm}' does not match approved target '{expected_norm}'"
        ));
    }
    Ok(())
}

fn build_focus_script(target_sel: &str) -> String {
    format!(
        r#"(() => {{
            const q = {sel};
            let el = null;
            try {{ el = document.querySelector(q); }} catch (_) {{}}
            if (!el) el = document.getElementById(q) || document.querySelector('[name=' + JSON.stringify(q) + ']');
            if (el) {{ el.focus(); return true; }}
            return false;
        }})()"#,
        sel = serde_json::to_string(target_sel).unwrap_or_else(|_| "\"\"".to_owned())
    )
}

fn check_focus_eval_result(eval: &Value, target_sel: &str) -> Result<(), String> {
    let focused = eval
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !focused {
        return Err(format!(
            "browser_type_focus_failed: could not find or focus target selector '{target_sel}'"
        ));
    }
    Ok(())
}

fn build_fill_form_script(fields: &Value, submit_form: bool) -> String {
    let fields_json = serde_json::to_string(fields).unwrap_or_else(|_| "[]".to_owned());
    format!(
        r#"(() => {{
            const fields = {fields_json};
            const findEl = (f) => {{
                if (f.selector) {{
                    try {{ const e = document.querySelector(f.selector); if (e) return e; }} catch (_) {{}}
                }}
                if (f.id) {{
                    const e = document.getElementById(f.id); if (e) return e;
                }}
                if (f.target) {{
                    try {{ const e = document.querySelector(f.target); if (e) return e; }} catch (_) {{}}
                    const byId = document.getElementById(f.target); if (byId) return byId;
                    const byName = document.querySelector('[name=' + JSON.stringify(f.target) + ']'); if (byName) return byName;
                    const byAria = document.querySelector('[aria-label=' + JSON.stringify(f.target) + ']'); if (byAria) return byAria;
                }}
                if (f.ref) {{
                    try {{ const e = document.querySelector(f.ref); if (e) return e; }} catch (_) {{}}
                    const byId = document.getElementById(f.ref); if (byId) return byId;
                    const byName = document.querySelector('[name=' + JSON.stringify(f.ref) + ']'); if (byName) return byName;
                    const byAria = document.querySelector('[aria-label=' + JSON.stringify(f.ref) + ']'); if (byAria) return byAria;
                }}
                if (f.name) {{
                    const e = document.querySelector('[name=' + JSON.stringify(f.name) + ']'); if (e) return e;
                }}
                if (f.label) {{
                    const lbl = Array.from(document.querySelectorAll('label')).find(
                        (l) => (l.textContent || '').trim().toLowerCase().includes(String(f.label).toLowerCase())
                    );
                    if (lbl) {{
                        if (lbl.htmlFor) {{ const e = document.getElementById(lbl.htmlFor); if (e) return e; }}
                        const nested = lbl.querySelector('input,textarea,select');
                        if (nested) return nested;
                    }}
                }}
                if (f.type) {{
                    const e = document.querySelector('input[type=' + JSON.stringify(f.type) + ']'); if (e) return e;
                }}
                return null;
            }};
            const setNativeValue = (el, val) => {{
                const proto = el.tagName === 'TEXTAREA'
                    ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype
                    : el.tagName === 'SELECT'
                        ? window.HTMLSelectElement && window.HTMLSelectElement.prototype
                        : window.HTMLInputElement && window.HTMLInputElement.prototype;
                const desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
                if (desc && desc.set) desc.set.call(el, val);
                else el.value = val;
            }};
            let filled = 0;
            let lastEl = null;
            const results = [];
            for (let i = 0; i < fields.length; i++) {{
                const f = fields[i] || {{}};
                const el = findEl(f);
                if (!el) {{
                    results.push({{ index: i, matched: false }});
                    continue;
                }}
                el.focus();
                setNativeValue(el, f.value == null ? '' : String(f.value));
                el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                filled += 1;
                lastEl = el;
                results.push({{ index: i, matched: true, tagName: el.tagName, inputType: el.type || null }});
            }}
            let submitted = false;
            if ({submit_form} && lastEl && lastEl.form) {{
                if (typeof lastEl.form.requestSubmit === 'function') lastEl.form.requestSubmit();
                else lastEl.form.submit();
                submitted = true;
            }}
            return {{ filled, total: fields.length, results, submitted }};
        }})()"#
    )
}

impl<'a> BrowserToolExecutor<'a> {
    pub fn new(cdp: &'a NativeCdpClient) -> Self {
        Self { cdp }
    }

    async fn resolve_backend_node_center(&self, backend_node_id: i64) -> Option<(f64, f64)> {
        let resolved = self
            .cdp
            .send_command(
                "DOM.resolveNode",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await
            .ok()?;
        let object_id = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)?;
        let eval = self
            .cdp
            .send_command(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": "function() { if (typeof this.scrollIntoView === 'function') this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); const r = this.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2, width: r.width, height: r.height }; }",
                    "returnByValue": true
                }),
            )
            .await
            .ok()?;
        let val = eval.get("result").and_then(|r| r.get("value"))?;
        let width = val.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let height = val.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some((val.get("x")?.as_f64()?, val.get("y")?.as_f64()?))
    }

    async fn focus_backend_node(&self, backend_node_id: i64) -> bool {
        let Ok(resolved) = self
            .cdp
            .send_command(
                "DOM.resolveNode",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await
        else {
            return false;
        };
        let Some(object_id) = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str)
        else {
            return false;
        };
        self.cdp
            .send_command(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": "function() { if (typeof this.scrollIntoView === 'function') this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); if (typeof this.focus === 'function') { this.focus(); return true; } return false; }",
                    "returnByValue": true
                }),
            )
            .await
            .ok()
            .and_then(|e| e.get("result").and_then(|r| r.get("value")).and_then(Value::as_bool))
            .unwrap_or(false)
    }

    async fn resolve_target_center(&self, target: &str) -> Result<(f64, f64), String> {
        if let Some(node_id) = parse_numeric_node_id(target)
            && let Some(pt) = self.resolve_backend_node_center(node_id).await
        {
            return Ok(pt);
        }
        let expr = build_locate_target_script(target);
        let eval = self
            .cdp
            .send_command(
                "Runtime.evaluate",
                json!({ "expression": expr, "returnByValue": true }),
            )
            .await?;
        let Some(val) = eval.get("result").and_then(|r| r.get("value")) else {
            return Err(format!(
                "browser_target_not_found: could not locate target '{target}'"
            ));
        };
        if !val.get("found").and_then(Value::as_bool).unwrap_or(false) {
            return Err(format!(
                "browser_target_not_found: could not locate target '{target}'"
            ));
        }
        let width = val.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let height = val.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        if width <= 0.0 || height <= 0.0 {
            return Err(format!(
                "browser_target_not_visible: target '{target}' has zero rendered size"
            ));
        }
        let x = val.get("x").and_then(Value::as_f64).ok_or_else(|| {
            format!("browser_target_not_found: missing x coordinate for '{target}'")
        })?;
        let y = val.get("y").and_then(Value::as_f64).ok_or_else(|| {
            format!("browser_target_not_found: missing y coordinate for '{target}'")
        })?;
        Ok((x, y))
    }

    async fn read_page_location_and_title(&self) -> (Option<String>, Option<String>) {
        if let Ok(eval) = self
            .cdp
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": "({ url: location.href, title: document.title })",
                    "returnByValue": true
                }),
            )
            .await
            && let Some(val) = eval.get("result").and_then(|r| r.get("value"))
        {
            let url = val.get("url").and_then(Value::as_str).map(str::to_owned);
            let title = val.get("title").and_then(Value::as_str).map(str::to_owned);
            return (url, title);
        }
        (None, None)
    }

    async fn verify_expected_hostname(&self, args: &Value) -> Result<(), String> {
        let Some(expected) = check_hostname_policy(args)? else {
            return Ok(());
        };
        let eval = self
            .cdp
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": "(location && location.hostname) ? String(location.hostname) : ''",
                    "returnByValue": true
                }),
            )
            .await?;
        let actual = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("");
        verify_hostname_match(&expected, actual)
    }

    pub async fn execute(&self, req: &BrowserToolRequest) -> Result<BrowserToolResult, String> {
        let secrets = collect_secret_values(&req.args);
        let res = self.execute_inner(req, &secrets).await;
        match res {
            Ok(mut data) => {
                redact_secrets_in_value(&mut data, &secrets);
                Ok(BrowserToolResult {
                    tool: req.tool.clone(),
                    ok: true,
                    data,
                })
            }
            Err(err) => Err(redact_secrets_in_str(&err, &secrets)),
        }
    }

    async fn execute_inner(
        &self,
        req: &BrowserToolRequest,
        _secrets: &[String],
    ) -> Result<Value, String> {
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
                let target = extract_target_arg(&req.args, "target");
                let (x, y) = if let Some(sel) = target {
                    self.resolve_target_center(sel).await?
                } else {
                    let x = req.args.get("x").and_then(Value::as_f64);
                    let y = req.args.get("y").and_then(Value::as_f64);
                    match (x, y) {
                        (Some(x), Some(y)) => (x, y),
                        _ => {
                            return Err(
                                "browser_click requires 'target' (selector/ref) or numeric 'x'/'y' coordinates"
                                    .to_owned(),
                            );
                        }
                    }
                };
                let button = req
                    .args
                    .get("button")
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                let double_click = req
                    .args
                    .get("doubleClick")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let modifiers = parse_modifiers_bitmask(&req.args);
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": x, "y": y, "modifiers": modifiers }),
                    )
                    .await?;
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mousePressed", "x": x, "y": y, "button": button, "clickCount": 1, "modifiers": modifiers }),
                    )
                    .await?;
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "clickCount": 1, "modifiers": modifiers }),
                    )
                    .await?;
                if double_click {
                    self.cdp
                        .send_command(
                            "Input.dispatchMouseEvent",
                            json!({ "type": "mousePressed", "x": x, "y": y, "button": button, "clickCount": 2, "modifiers": modifiers }),
                        )
                        .await?;
                    self.cdp
                        .send_command(
                            "Input.dispatchMouseEvent",
                            json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "clickCount": 2, "modifiers": modifiers }),
                        )
                        .await?;
                }
                if target.is_some() {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                let (url, title) = self.read_page_location_and_title().await;
                let mut out = json!({ "clicked": true, "x": x, "y": y });
                if let Some(obj) = out.as_object_mut() {
                    if let Some(u) = url {
                        obj.insert("url".to_owned(), Value::String(u));
                    }
                    if let Some(t) = title {
                        obj.insert("title".to_owned(), Value::String(t));
                    }
                }
                out
            }
            "browser_type" => {
                self.verify_expected_hostname(&req.args).await?;
                let text = req
                    .args
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "browser_type requires 'text'".to_owned())?;
                if contains_credential_ref_marker(text) {
                    return Err(
                        "credential_reference_expired: unresolved credential reference cannot be typed literally"
                            .to_owned(),
                    );
                }
                let secret_fill = req
                    .args
                    .get("__secretFill")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(target_sel) = req
                    .args
                    .get("selector")
                    .or_else(|| req.args.get("ref"))
                    .or_else(|| req.args.get("target"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let focused_by_node = match parse_numeric_node_id(target_sel) {
                        Some(node_id) => self.focus_backend_node(node_id).await,
                        None => false,
                    };
                    if !focused_by_node {
                        let focus_expr = build_focus_script(target_sel);
                        let focus_eval = self
                            .cdp
                            .send_command(
                                "Runtime.evaluate",
                                json!({ "expression": focus_expr, "returnByValue": true }),
                            )
                            .await
                            .map_err(|e| {
                                format!(
                                    "browser_type_focus_failed: failed evaluating focus selector: {e}"
                                )
                            })?;
                        check_focus_eval_result(&focus_eval, target_sel)?;
                    }
                }
                let raw = self
                    .cdp
                    .send_command("Input.insertText", json!({ "text": text }))
                    .await?;
                if req
                    .args
                    .get("submit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let enter = parse_key_combo("Enter");
                    let _ = self
                        .cdp
                        .send_command("Input.dispatchKeyEvent", enter.key_down_params())
                        .await;
                    let _ = self
                        .cdp
                        .send_command("Input.dispatchKeyEvent", enter.key_up_params())
                        .await;
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                if secret_fill {
                    json!({ "typed": true, "secretFill": true })
                } else {
                    raw
                }
            }
            "browser_press_key" => {
                let key = req
                    .args
                    .get("key")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "browser_press_key requires 'key'".to_owned())?;
                let spec = parse_key_combo(key);
                self.cdp
                    .send_command("Input.dispatchKeyEvent", spec.key_down_params())
                    .await?;
                let res = self
                    .cdp
                    .send_command("Input.dispatchKeyEvent", spec.key_up_params())
                    .await?;
                if spec.key == "Enter" {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                res
            }
            "browser_fill_form" => {
                self.verify_expected_hostname(&req.args).await?;
                let fields = req
                    .args
                    .get("fields")
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                if let Some(arr) = fields.as_array() {
                    for f in arr {
                        if let Some(v) = f.get("value").and_then(Value::as_str)
                            && contains_credential_ref_marker(v)
                        {
                            return Err(
                                "credential_reference_expired: unresolved credential reference cannot be filled literally"
                                    .to_owned(),
                            );
                        }
                    }
                }
                let submit_form = req
                    .args
                    .get("submit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let expr = build_fill_form_script(&fields, submit_form);
                let eval = self
                    .cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "returnByValue": true }),
                    )
                    .await?;
                eval.get("result")
                    .and_then(|r| r.get("value"))
                    .cloned()
                    .unwrap_or(eval)
            }
            "browser_select_option" => {
                let target = extract_target_arg(&req.args, "target").unwrap_or("select");
                let values: Vec<String> =
                    if let Some(arr) = req.args.get("values").and_then(Value::as_array) {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    } else if let Some(v) = req.args.get("value").and_then(Value::as_str) {
                        vec![v.to_owned()]
                    } else {
                        Vec::new()
                    };
                let expr = build_select_option_script(target, &values);
                let eval = self
                    .cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "returnByValue": true }),
                    )
                    .await?;
                if let Some(val) = eval.get("result").and_then(|r| r.get("value")) {
                    if val.get("found").and_then(Value::as_bool) == Some(false) {
                        return Err(format!(
                            "browser_target_not_found: could not locate select target '{target}'"
                        ));
                    }
                    val.clone()
                } else {
                    eval
                }
            }
            "browser_hover" => {
                let (x, y) = if let Some(sel) = extract_target_arg(&req.args, "target") {
                    self.resolve_target_center(sel).await?
                } else {
                    let x = req.args.get("x").and_then(Value::as_f64);
                    let y = req.args.get("y").and_then(Value::as_f64);
                    match (x, y) {
                        (Some(x), Some(y)) => (x, y),
                        _ => {
                            return Err(
                                "browser_hover requires 'target' (selector/ref) or numeric 'x'/'y' coordinates"
                                    .to_owned(),
                            );
                        }
                    }
                };
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": x, "y": y }),
                    )
                    .await?
            }
            "browser_drag" => {
                let (fx, fy) = if let Some(start) = req
                    .args
                    .get("startTarget")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.resolve_target_center(start).await?
                } else {
                    (
                        req.args.get("fromX").and_then(Value::as_f64).unwrap_or(0.0),
                        req.args.get("fromY").and_then(Value::as_f64).unwrap_or(0.0),
                    )
                };
                let (tx, ty) = if let Some(end) = req
                    .args
                    .get("endTarget")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.resolve_target_center(end).await?
                } else {
                    (
                        req.args.get("toX").and_then(Value::as_f64).unwrap_or(0.0),
                        req.args.get("toY").and_then(Value::as_f64).unwrap_or(0.0),
                    )
                };
                self.cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": fx, "y": fy }),
                    )
                    .await?;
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
                let text = req
                    .args
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let regex = req
                    .args
                    .get("regex")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if text.is_some() || regex.is_some() {
                    let expr = build_find_elements_script(text, regex);
                    let eval = self
                        .cdp
                        .send_command(
                            "Runtime.evaluate",
                            json!({ "expression": expr, "returnByValue": true }),
                        )
                        .await?;
                    eval.get("result")
                        .and_then(|r| r.get("value"))
                        .cloned()
                        .unwrap_or(eval)
                } else {
                    let query = req.args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    self.cdp
                        .send_command("DOM.performSearch", json!({ "query": query }))
                        .await?
                }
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
                let text = req
                    .args
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let text_gone = req
                    .args
                    .get("textGone")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let time_ms = req
                    .args
                    .get("time")
                    .and_then(Value::as_f64)
                    .filter(|t| *t >= 0.0)
                    .map(|secs| (secs * 1000.0).round() as u64);
                let explicit_ms = req.args.get("ms").and_then(Value::as_u64);

                if text.is_some() || text_gone.is_some() {
                    let timeout_ms = time_ms.or(explicit_ms).unwrap_or(10_000).min(30_000);
                    let start = tokio::time::Instant::now();
                    let check_expr = build_wait_for_check_script(text, text_gone);
                    let mut last_url = String::new();
                    let mut last_title = String::new();
                    loop {
                        if let Ok(eval) = self
                            .cdp
                            .send_command(
                                "Runtime.evaluate",
                                json!({ "expression": check_expr, "returnByValue": true }),
                            )
                            .await
                            && let Some(val) = eval.get("result").and_then(|r| r.get("value"))
                        {
                            if let Some(u) = val.get("url").and_then(Value::as_str) {
                                last_url = u.to_owned();
                            }
                            if let Some(t) = val.get("title").and_then(Value::as_str) {
                                last_title = t.to_owned();
                            }
                            if val.get("matched").and_then(Value::as_bool).unwrap_or(false) {
                                break json!({
                                    "matched": true,
                                    "waitedMs": start.elapsed().as_millis() as u64,
                                    "url": last_url,
                                    "title": last_title,
                                });
                            }
                        }
                        if start.elapsed().as_millis() as u64 >= timeout_ms {
                            return Err(format!(
                                "browser_wait_timeout: condition not met within {timeout_ms}ms (url='{last_url}', title='{last_title}')"
                            ));
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                } else {
                    let ms = time_ms.or(explicit_ms).unwrap_or(100).min(30_000);
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                    json!({ "waitedMs": ms })
                }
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
                if contains_credential_ref_marker(code) {
                    return Err(
                        "credential_reference_forbidden: credential references cannot be passed to browser_run_code"
                            .to_owned(),
                    );
                }
                let expr = build_run_code_expression(code);
                let eval = self
                    .cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({ "expression": expr, "awaitPromise": true, "returnByValue": true }),
                    )
                    .await?;
                if let Some(exc) = eval.get("exceptionDetails") {
                    let msg = exc
                        .get("exception")
                        .and_then(|e| e.get("description"))
                        .and_then(Value::as_str)
                        .or_else(|| exc.get("text").and_then(Value::as_str))
                        .unwrap_or("JavaScript execution failed");
                    return Err(format!("browser_run_code_failed: {msg}"));
                }
                eval
            }
            other => {
                return Err(format!("Unsupported browser tool '{other}'"));
            }
        };

        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_policy_fails_closed_when_secret_fill_missing_hostname() {
        // Non-secret fill without hostname is allowed
        assert_eq!(
            check_hostname_policy(&json!({ "text": "hello" })).unwrap(),
            None
        );

        // Secret fill with missing or blank hostname MUST fail closed
        let err_missing = check_hostname_policy(&json!({ "__secretFill": true })).unwrap_err();
        assert!(err_missing.contains("credential_hostname_missing"));
        let err_blank = check_hostname_policy(&json!({
            "__secretFill": true,
            "__expectedHostname": "   "
        }))
        .unwrap_err();
        assert!(err_blank.contains("credential_hostname_missing"));

        // Secret fill with valid hostname returns normalized host
        assert_eq!(
            check_hostname_policy(&json!({
                "__secretFill": true,
                "__expectedHostname": "login.example.com"
            }))
            .unwrap()
            .as_deref(),
            Some("login.example.com")
        );
    }

    #[test]
    fn verify_hostname_match_normalizes_and_rejects_mismatches() {
        assert!(verify_hostname_match("Login.Example.COM.", "login.example.com").is_ok());
        assert!(verify_hostname_match("127.0.0.1", "127.0.0.1").is_ok());
        assert!(
            verify_hostname_match("login.example.com", "evil.example.com")
                .unwrap_err()
                .contains("credential_hostname_mismatch")
        );
        assert!(
            verify_hostname_match("login.example.com", "")
                .unwrap_err()
                .contains("credential_hostname_mismatch")
        );
    }

    #[test]
    fn credential_reference_markers_detected_for_all_prefixes() {
        assert!(contains_credential_ref_marker(
            "$BOTSEAT_CREDENTIAL_PASSWORD_1234"
        ));
        assert!(contains_credential_ref_marker(
            "${BOTSEAT_CREDENTIAL_TOTP_abcd}"
        ));
        assert!(contains_credential_ref_marker(
            "$BOTSEAT_BITWARDEN_USERNAME_9999"
        ));
        assert!(contains_credential_ref_marker(
            "${BOTSEAT_BITWARDEN_PASSWORD_0000}"
        ));
        assert!(contains_credential_ref_marker(
            "$BOTSEAT_SECRET_UNRAID_ROOT_PASSWORD"
        ));
        assert!(contains_credential_ref_marker(
            "${BOTSEAT_SECRET_UNRAID_ROOT_PASSWORD}"
        ));
        assert!(!contains_credential_ref_marker("normal user text"));
    }

    #[test]
    fn check_hostname_policy_enforces_credential_and_allows_process_secret_without_hostname() {
        // Vault credential fill requires non-empty hostname by default
        assert!(
            check_hostname_policy(&json!({ "__secretFill": true }))
                .unwrap_err()
                .contains("credential_hostname_missing")
        );
        assert!(
            check_hostname_policy(&json!({
                "__secretFill": true,
                "__secretFillKind": "credential"
            }))
            .unwrap_err()
            .contains("credential_hostname_missing")
        );
        assert_eq!(
            check_hostname_policy(&json!({
                "__secretFill": true,
                "__secretFillKind": "credential",
                "__expectedHostname": "login.example.com"
            }))
            .unwrap()
            .as_deref(),
            Some("login.example.com")
        );

        // Process-secret fill allows omitted hostname while still honoring an explicit hostname
        assert_eq!(
            check_hostname_policy(&json!({
                "__secretFill": true,
                "__secretFillKind": "process_secret"
            }))
            .unwrap(),
            None
        );
        assert_eq!(
            check_hostname_policy(&json!({
                "__secretFill": true,
                "__secretFillKind": "process_secret",
                "__expectedHostname": "10.255.0.75"
            }))
            .unwrap()
            .as_deref(),
            Some("10.255.0.75")
        );
    }

    #[test]
    fn fill_form_and_focus_script_generation_handles_selectors_and_submit() {
        let focus = build_focus_script("#password");
        assert!(focus.contains("document.querySelector"));
        assert!(focus.contains("\"#password\""));
        assert!(focus.contains("el.focus()"));

        let fill = build_fill_form_script(
            &json!([
                { "selector": "input[name=username]", "value": "alice" },
                { "type": "password", "value": "pw" }
            ]),
            true,
        );
        assert!(fill.contains("requestSubmit"));
        assert!(fill.contains("new Event('input'"));
        assert!(fill.contains("if (true && lastEl && lastEl.form)"));
        // Explicit `f.target` and `f.ref` must take precedence over descriptive `f.name`
        let target_idx = fill.find("if (f.target)").expect("must check f.target");
        let ref_idx = fill.find("if (f.ref)").expect("must check f.ref");
        let name_idx = fill.find("if (f.name)").expect("must check f.name");
        assert!(target_idx < name_idx && ref_idx < name_idx);
    }

    #[test]
    fn redaction_strips_raw_debug_json_and_url_encoded_secrets() {
        let secret = "P@ss \"quote\" \\slash\nspace!".to_owned();
        let dbg_inner = {
            let d = format!("{secret:?}");
            d[1..d.len() - 1].to_owned()
        };
        let json_inner = {
            let j = serde_json::to_string(&secret).unwrap();
            j[1..j.len() - 1].to_owned()
        };
        let url_upper = percent_encode_secret(&secret, false, false);
        let url_lower = percent_encode_secret(&secret, false, true);
        let url_plus = percent_encode_secret(&secret, true, false);

        let payload = format!(
            "raw={secret} dbg={dbg_inner} json={json_inner} u1={url_upper} u2={url_lower} u3={url_plus}"
        );
        let redacted = redact_secrets_in_str(&payload, std::slice::from_ref(&secret));
        assert!(!redacted.contains(&secret));
        assert!(!redacted.contains(&dbg_inner));
        assert!(!redacted.contains(&json_inner));
        assert!(!redacted.contains(&url_upper));
        assert!(!redacted.contains(&url_lower));
        assert!(!redacted.contains(&url_plus));
        assert_eq!(redacted.matches("[REDACTED]").count(), 6);

        let mut val = json!({ "err": payload, "nested": [dbg_inner] });
        redact_secrets_in_value(&mut val, &[secret]);
        assert!(!val.to_string().contains("quote"));
        assert!(!val.to_string().contains("slash"));
    }

    #[test]
    fn redaction_strips_base64_and_html_entity_variants_and_harvests_field_values() {
        use base64::Engine as _;
        let secret = "a&<b>\"'c?+=".to_owned();
        let b64_std = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        let b64_nopad = base64::engine::general_purpose::STANDARD_NO_PAD.encode(secret.as_bytes());
        let b64_url = base64::engine::general_purpose::URL_SAFE.encode(secret.as_bytes());
        let b64_url_nopad =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret.as_bytes());
        let html_39 = html_encode_secret(&secret, "&#39;");
        let html_x27 = html_encode_secret(&secret, "&#x27;");
        let html_apos = html_encode_secret(&secret, "&apos;");

        let payload = format!(
            "s1={b64_std} s2={b64_nopad} u1={b64_url} u2={b64_url_nopad} h1={html_39} h2={html_x27} h3={html_apos}"
        );
        let redacted = redact_secrets_in_str(&payload, std::slice::from_ref(&secret));
        for forbidden in [
            &secret,
            &b64_std,
            &b64_nopad,
            &b64_url,
            &b64_url_nopad,
            &html_39,
            &html_x27,
            &html_apos,
        ] {
            assert!(
                !redacted.contains(forbidden),
                "leaked variant '{forbidden}' in '{redacted}'"
            );
        }
        assert_eq!(redacted.matches("[REDACTED]").count(), 7);

        // collect_secret_values must harvest fields[].value when __secretFill is true even without __secretValues
        let harvested = collect_secret_values(&json!({
            "__secretFill": true,
            "fields": [
                { "selector": "#user", "value": "alice@corp.test" },
                { "selector": "#pass", "value": secret }
            ]
        }));
        assert!(harvested.contains(&"alice@corp.test".to_owned()));
        assert!(harvested.contains(&secret));
    }

    #[test]
    fn browser_type_focus_eval_fails_closed_when_selector_not_found() {
        assert!(check_focus_eval_result(&json!({ "result": { "value": true } }), "#pw").is_ok());
        assert!(
            check_focus_eval_result(&json!({ "result": { "value": false } }), "#pw")
                .unwrap_err()
                .contains("browser_type_focus_failed")
        );
        assert!(
            check_focus_eval_result(&json!({}), "#pw")
                .unwrap_err()
                .contains("browser_type_focus_failed")
        );
    }
}
