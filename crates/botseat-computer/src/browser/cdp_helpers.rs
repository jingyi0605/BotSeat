//! Pure CDP script builders and input/key-combo translators for browser automation tools.

use serde_json::{Value, json};

/// Parsed CDP `Input.dispatchKeyEvent` specification for a key or modifier combo (e.g. `Enter`, `Control+a`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPressSpec {
    pub key: String,
    pub code: String,
    pub virtual_key_code: u32,
    pub modifiers: u32,
    pub text: Option<String>,
    pub commands: Option<Vec<String>>,
}

impl KeyPressSpec {
    pub fn key_down_params(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("type".to_owned(), json!("keyDown"));
        obj.insert("key".to_owned(), json!(self.key));
        if !self.code.is_empty() {
            obj.insert("code".to_owned(), json!(self.code));
        }
        if self.virtual_key_code > 0 {
            obj.insert(
                "windowsVirtualKeyCode".to_owned(),
                json!(self.virtual_key_code),
            );
            obj.insert(
                "nativeVirtualKeyCode".to_owned(),
                json!(self.virtual_key_code),
            );
        }
        if self.modifiers > 0 {
            obj.insert("modifiers".to_owned(), json!(self.modifiers));
        }
        if let Some(text) = &self.text {
            obj.insert("text".to_owned(), json!(text));
            obj.insert("unmodifiedText".to_owned(), json!(text));
        }
        if let Some(cmds) = &self.commands {
            obj.insert("commands".to_owned(), json!(cmds));
        }
        Value::Object(obj)
    }

    pub fn key_up_params(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("type".to_owned(), json!("keyUp"));
        obj.insert("key".to_owned(), json!(self.key));
        if !self.code.is_empty() {
            obj.insert("code".to_owned(), json!(self.code));
        }
        if self.virtual_key_code > 0 {
            obj.insert(
                "windowsVirtualKeyCode".to_owned(),
                json!(self.virtual_key_code),
            );
            obj.insert(
                "nativeVirtualKeyCode".to_owned(),
                json!(self.virtual_key_code),
            );
        }
        if self.modifiers > 0 {
            obj.insert("modifiers".to_owned(), json!(self.modifiers));
        }
        Value::Object(obj)
    }
}

/// Parse CDP mouse/keyboard modifier array (`["Control", "Shift"]`) into the CDP bitmask
/// (`Alt = 1, Control = 2, Meta = 4, Shift = 8`).
pub fn parse_modifiers_bitmask(args: &Value) -> u32 {
    let mut mask = 0u32;
    if let Some(arr) = args.get("modifiers").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                mask |= modifier_bit(s);
            }
        }
    }
    mask
}

fn modifier_bit(token: &str) -> u32 {
    match token.trim().to_ascii_lowercase().as_str() {
        "alt" | "option" => 1,
        "control" | "ctrl" => 2,
        "meta" | "command" | "cmd" | "super" | "controlormeta" => 4,
        "shift" => 8,
        _ => 0,
    }
}

/// Parse a Playwright/DOM key expression (e.g. `"Enter"`, `"Control+a"`, `"Shift+Tab"`)
/// into full CDP `Input.dispatchKeyEvent` parameters including virtual key codes, text,
/// and editing commands so form submission and text editing work reliably on real Chromium.
pub fn parse_key_combo(raw: &str) -> KeyPressSpec {
    let trimmed = raw.trim();
    if trimmed == "+" {
        return KeyPressSpec {
            key: "+".to_owned(),
            code: "Equal".to_owned(),
            virtual_key_code: 187,
            modifiers: 8,
            text: Some("+".to_owned()),
            commands: None,
        };
    }

    let parts: Vec<&str> = trimmed
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut modifiers = 0u32;
    let main_token = if parts.len() > 1 {
        for mod_part in &parts[..parts.len() - 1] {
            let bit = if mod_part.eq_ignore_ascii_case("ControlOrMeta") {
                2 // Chromium runs on Linux inside botseat-computer
            } else {
                modifier_bit(mod_part)
            };
            modifiers |= bit;
        }
        parts[parts.len() - 1]
    } else {
        parts.first().copied().unwrap_or(trimmed)
    };

    let has_non_shift_mod = (modifiers & (1 | 2 | 4)) != 0;
    let lower = main_token.to_ascii_lowercase();

    let (key, code, vk, text) = match lower.as_str() {
        "enter" | "return" => (
            "Enter".to_owned(),
            "Enter".to_owned(),
            13,
            if has_non_shift_mod {
                None
            } else {
                Some("\r".to_owned())
            },
        ),
        "tab" => ("Tab".to_owned(), "Tab".to_owned(), 9, None),
        "backspace" => ("Backspace".to_owned(), "Backspace".to_owned(), 8, None),
        "escape" | "esc" => ("Escape".to_owned(), "Escape".to_owned(), 27, None),
        "space" | " " => (
            " ".to_owned(),
            "Space".to_owned(),
            32,
            if has_non_shift_mod {
                None
            } else {
                Some(" ".to_owned())
            },
        ),
        "delete" | "del" => ("Delete".to_owned(), "Delete".to_owned(), 46, None),
        "arrowleft" | "left" => ("ArrowLeft".to_owned(), "ArrowLeft".to_owned(), 37, None),
        "arrowup" | "up" => ("ArrowUp".to_owned(), "ArrowUp".to_owned(), 38, None),
        "arrowright" | "right" => ("ArrowRight".to_owned(), "ArrowRight".to_owned(), 39, None),
        "arrowdown" | "down" => ("ArrowDown".to_owned(), "ArrowDown".to_owned(), 40, None),
        "home" => ("Home".to_owned(), "Home".to_owned(), 36, None),
        "end" => ("End".to_owned(), "End".to_owned(), 35, None),
        "pageup" => ("PageUp".to_owned(), "PageUp".to_owned(), 33, None),
        "pagedown" => ("PageDown".to_owned(), "PageDown".to_owned(), 34, None),
        "insert" => ("Insert".to_owned(), "Insert".to_owned(), 45, None),
        _ if lower.starts_with('f')
            && lower[1..]
                .parse::<u32>()
                .ok()
                .is_some_and(|n| (1..=12).contains(&n)) =>
        {
            let n = lower[1..].parse::<u32>().unwrap_or(1);
            let f_name = format!("F{n}");
            (f_name.clone(), f_name, 111 + n, None)
        }
        _ => {
            let mut chars = main_token.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                if ch.is_ascii_alphabetic() {
                    let upper = ch.to_ascii_uppercase();
                    let code = format!("Key{upper}");
                    let vk = upper as u32;
                    let text = if has_non_shift_mod {
                        None
                    } else {
                        Some(ch.to_string())
                    };
                    (ch.to_string(), code, vk, text)
                } else if ch.is_ascii_digit() {
                    let code = format!("Digit{ch}");
                    let vk = ch as u32;
                    let text = if has_non_shift_mod {
                        None
                    } else {
                        Some(ch.to_string())
                    };
                    (ch.to_string(), code, vk, text)
                } else {
                    let text = if has_non_shift_mod {
                        None
                    } else {
                        Some(ch.to_string())
                    };
                    (ch.to_string(), String::new(), 0, text)
                }
            } else {
                (main_token.to_owned(), String::new(), 0, None)
            }
        }
    };

    let commands = if (modifiers & (2 | 4)) != 0 && (modifiers & (1 | 8)) == 0 {
        match key.to_ascii_lowercase().as_str() {
            "a" => Some(vec!["selectAll".to_owned()]),
            "c" => Some(vec!["copy".to_owned()]),
            "x" => Some(vec!["cut".to_owned()]),
            "v" => Some(vec!["paste".to_owned()]),
            "z" => Some(vec!["undo".to_owned()]),
            _ => None,
        }
    } else {
        None
    };

    KeyPressSpec {
        key,
        code,
        virtual_key_code: vk,
        modifiers,
        text,
        commands,
    }
}

/// Extract a non-empty target selector/ref from tool arguments (`target` -> `selector` -> `ref`).
pub fn extract_target_arg<'a>(args: &'a Value, primary_key: &str) -> Option<&'a str> {
    args.get(primary_key)
        .or_else(|| args.get("selector"))
        .or_else(|| args.get("ref"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Parse a numeric CDP `backendDOMNodeId` from a target string (e.g. `"235"`).
pub fn parse_numeric_node_id(target: &str) -> Option<i64> {
    let trimmed = target.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<i64>().ok().filter(|id| *id > 0)
}

/// Build an in-page JS expression that locates an element by CSS selector, id, name,
/// aria-label, placeholder, or visible interactive text, scrolls it into view, and returns
/// its viewport center coordinates.
pub fn build_locate_target_script(target: &str) -> String {
    let sel_json = serde_json::to_string(target).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(() => {{
            const q = {sel_json};
            let el = null;
            try {{ el = document.querySelector(q); }} catch (_) {{}}
            if (!el) el = document.getElementById(q);
            if (!el) el = document.querySelector('[name=' + JSON.stringify(q) + ']');
            if (!el) el = document.querySelector('[aria-label=' + JSON.stringify(q) + ']');
            if (!el) el = document.querySelector('[placeholder=' + JSON.stringify(q) + ']');
            if (!el) {{
                const qNorm = q.trim().toLowerCase();
                const candidates = Array.from(document.querySelectorAll(
                    'button, a, input[type="submit"], input[type="button"], [role="button"], [role="link"], [role="tab"], [role="menuitem"], label'
                ));
                el = candidates.find((c) => {{
                    const txt = (c.innerText || c.textContent || c.value || c.getAttribute('aria-label') || '').trim().toLowerCase();
                    return txt === qNorm;
                }}) || candidates.find((c) => {{
                    const txt = (c.innerText || c.textContent || c.value || c.getAttribute('aria-label') || '').trim().toLowerCase();
                    return qNorm.length > 0 && txt.includes(qNorm);
                }}) || null;
            }}
            if (!el) return {{ found: false }};
            if (typeof el.scrollIntoView === 'function') {{
                el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
            }}
            const r = el.getBoundingClientRect();
            return {{
                found: true,
                x: r.left + r.width / 2,
                y: r.top + r.height / 2,
                width: r.width,
                height: r.height,
                tagName: el.tagName || null
            }};
        }})()"#
    )
}

/// Build an in-page JS expression that selects one or more options on a `<select>` element
/// matched by CSS selector, id, name, aria-label, or `<label>`, matching options by either
/// option `value` or visible label text.
pub fn build_select_option_script(target: &str, values: &[String]) -> String {
    let sel_json = serde_json::to_string(target).unwrap_or_else(|_| "\"\"".to_owned());
    let vals_json = serde_json::to_string(values).unwrap_or_else(|_| "[]".to_owned());
    format!(
        r#"(() => {{
            const q = {sel_json};
            const wanted = {vals_json};
            let el = null;
            try {{ el = document.querySelector(q); }} catch (_) {{}}
            if (!el) el = document.getElementById(q);
            if (!el) el = document.querySelector('[name=' + JSON.stringify(q) + ']');
            if (!el) el = document.querySelector('[aria-label=' + JSON.stringify(q) + ']');
            if (!el) {{
                const lbl = Array.from(document.querySelectorAll('label')).find(
                    (l) => (l.textContent || '').trim().toLowerCase().includes(q.toLowerCase())
                );
                if (lbl) {{
                    if (lbl.htmlFor) el = document.getElementById(lbl.htmlFor);
                    if (!el) el = lbl.querySelector('select');
                }}
            }}
            if (!el) return {{ found: false, selectedValues: [] }};
            const opts = Array.from(el.options || []);
            const wantedLower = wanted.map((w) => String(w).trim().toLowerCase());
            const selectedValues = [];
            if (el.multiple) {{
                for (const opt of opts) {{
                    const v = String(opt.value || '').trim();
                    const t = String(opt.textContent || '').trim();
                    const match = wanted.includes(v) || wanted.includes(t)
                        || wantedLower.includes(v.toLowerCase()) || wantedLower.includes(t.toLowerCase());
                    opt.selected = match;
                    if (match) selectedValues.push(opt.value);
                }}
            }} else if (wanted.length > 0) {{
                const targetVal = wanted[0];
                const targetLower = wantedLower[0];
                const matchedOpt = opts.find((o) => String(o.value || '').trim() === targetVal || String(o.textContent || '').trim() === targetVal)
                    || opts.find((o) => String(o.value || '').trim().toLowerCase() === targetLower || String(o.textContent || '').trim().toLowerCase() === targetLower);
                if (matchedOpt) {{
                    el.value = matchedOpt.value;
                    matchedOpt.selected = true;
                    selectedValues.push(matchedOpt.value);
                }} else {{
                    el.value = targetVal;
                }}
            }}
            el.dispatchEvent(new Event('input', {{ bubbles: true }}));
            el.dispatchEvent(new Event('change', {{ bubbles: true }}));
            return {{ found: true, selectedValues }};
        }})()"#
    )
}

/// Build an in-page JS expression checking whether `text` is present and/or `textGone` is absent.
pub fn build_wait_for_check_script(text: Option<&str>, text_gone: Option<&str>) -> String {
    let text_json = serde_json::to_string(&text).unwrap_or_else(|_| "null".to_owned());
    let gone_json = serde_json::to_string(&text_gone).unwrap_or_else(|_| "null".to_owned());
    format!(
        r#"(() => {{
            const body = (document.body && document.body.innerText) ? String(document.body.innerText) : '';
            const want = {text_json};
            const gone = {gone_json};
            const hasWant = want === null ? true : body.includes(want);
            const isGone = gone === null ? true : !body.includes(gone);
            return {{
                matched: hasWant && isGone,
                url: (location && location.href) ? String(location.href) : '',
                title: document.title ? String(document.title) : ''
            }};
        }})()"#
    )
}

/// Build an in-page JS expression searching visible elements by substring or regex.
pub fn build_find_elements_script(text: Option<&str>, regex: Option<&str>) -> String {
    let text_json = serde_json::to_string(&text).unwrap_or_else(|_| "null".to_owned());
    let regex_json = serde_json::to_string(&regex).unwrap_or_else(|_| "null".to_owned());
    format!(
        r#"(() => {{
            const wantText = {text_json};
            const wantRegex = {regex_json};
            let rx = null;
            if (wantRegex !== null) {{
                try {{ rx = new RegExp(wantRegex, 'i'); }} catch (e) {{ return {{ error: String(e), matches: [] }}; }}
            }}
            const nodes = Array.from(document.querySelectorAll('a, button, input, textarea, select, label, h1, h2, h3, h4, p, span, div, li, td, th'));
            const matches = [];
            for (const el of nodes) {{
                if (matches.length >= 30) break;
                const txt = (el.innerText || el.textContent || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '').trim();
                if (!txt || txt.length > 300) continue;
                const ok = rx ? rx.test(txt) : (wantText !== null ? txt.toLowerCase().includes(wantText.toLowerCase()) : false);
                if (!ok) continue;
                const nameAttr = el.getAttribute('name');
                const idAttr = el.id || null;
                let selector = el.tagName.toLowerCase();
                if (idAttr) selector = '#' + idAttr;
                else if (nameAttr) selector = selector + '[name=' + JSON.stringify(nameAttr) + ']';
                matches.push({{
                    tagName: el.tagName,
                    role: el.getAttribute('role') || null,
                    text: txt.slice(0, 160),
                    id: idAttr,
                    name: nameAttr,
                    selector
                }});
            }}
            return {{ matches }};
        }})()"#
    )
}

/// Detect whether a `browser_run_code` snippet is a function/arrow handler (such as Playwright's
/// `async (page) => { ... }`) rather than a direct JS expression.
pub fn is_function_handler_code(code: &str) -> bool {
    let s = code.trim();
    if s.is_empty() {
        return false;
    }
    if s.starts_with("async function") || s.starts_with("function ") || s.starts_with("function(") {
        return true;
    }
    // Check arrow function syntax: `async (...) =>`, `async ident =>`, `(...) =>`, `ident =>`
    let rest = s.strip_prefix("async").map(str::trim_start).unwrap_or(s);
    if rest.starts_with('(') {
        if let Some(close_idx) = rest.find(')') {
            return rest[close_idx + 1..].trim_start().starts_with("=>");
        }
        return false;
    }
    let ident_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$')
        .count();
    if ident_len > 0 {
        return rest[ident_len..].trim_start().starts_with("=>");
    }
    false
}

/// Wrap Playwright-style `async (page) => { ... }` handlers so they actually invoke inside CDP
/// `Runtime.evaluate` with a lightweight in-page `page` shim, while leaving direct JS expressions
/// untouched for backward compatibility.
pub fn build_run_code_expression(code: &str) -> String {
    let trimmed = code.trim().trim_end_matches(';');
    if !is_function_handler_code(trimmed) {
        return code.to_owned();
    }
    format!(
        r#"(async () => {{
            const __setNative = (el, val) => {{
                const proto = el.tagName === 'TEXTAREA'
                    ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype
                    : el.tagName === 'SELECT'
                        ? window.HTMLSelectElement && window.HTMLSelectElement.prototype
                        : window.HTMLInputElement && window.HTMLInputElement.prototype;
                const desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
                if (desc && desc.set) desc.set.call(el, val);
                else el.value = val;
            }};
            const __ariaSnap = (root) => {{
                const r = root || document.body;
                if (!r) return '';
                const els = Array.from(r.querySelectorAll('h1,h2,h3,a,button,input,textarea,select,label,[role]'));
                return els.slice(0, 120).map((el) => {{
                    const tag = el.tagName.toLowerCase();
                    const role = el.getAttribute('role') || (tag === 'a' ? 'link' : tag === 'button' || el.type === 'submit' ? 'button' : (tag === 'input' || tag === 'textarea') ? 'textbox' : tag);
                    const name = (el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.getAttribute('name') || el.innerText || el.textContent || '').trim().slice(0, 80);
                    const sel = el.id ? ('#' + el.id) : (el.getAttribute('name') ? (tag + '[name=' + JSON.stringify(el.getAttribute('name')) + ']') : tag);
                    return '- ' + role + (name ? (' ' + JSON.stringify(name)) : '') + ' [' + sel + ']';
                }}).join('\n');
            }};
            const __makeLocator = (selector, idx) => {{
                const resolveAll = () => Array.from(document.querySelectorAll(selector));
                const resolveOne = () => {{
                    const all = resolveAll();
                    if (typeof idx === 'number') return all[idx] || null;
                    return all[0] || null;
                }};
                return {{
                    first: () => __makeLocator(selector, 0),
                    nth: (i) => __makeLocator(selector, i),
                    count: async () => resolveAll().length,
                    isVisible: async () => {{
                        const el = resolveOne();
                        if (!el) return false;
                        const rect = el.getBoundingClientRect();
                        return rect.width > 0 && rect.height > 0;
                    }},
                    inputValue: async () => {{
                        const el = resolveOne();
                        return el && 'value' in el ? String(el.value) : '';
                    }},
                    textContent: async () => {{
                        const el = resolveOne();
                        return el ? (el.textContent || '') : null;
                    }},
                    innerText: async () => {{
                        const el = resolveOne();
                        return el ? (el.innerText || '') : '';
                    }},
                    innerHTML: async () => {{
                        const el = resolveOne();
                        return el ? (el.innerHTML || '') : '';
                    }},
                    getAttribute: async (k) => {{
                        const el = resolveOne();
                        return el ? el.getAttribute(k) : null;
                    }},
                    allTextContents: async () => resolveAll().map((e) => e.textContent || ''),
                    allInnerTexts: async () => resolveAll().map((e) => e.innerText || ''),
                    click: async () => {{
                        const el = resolveOne();
                        if (!el) throw new Error('locator not found: ' + selector);
                        el.scrollIntoView({{ block: 'center', inline: 'center' }});
                        el.click();
                    }},
                    fill: async (val) => {{
                        const el = resolveOne();
                        if (!el) throw new Error('locator not found: ' + selector);
                        el.focus();
                        __setNative(el, val == null ? '' : String(val));
                        el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                        el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                    }},
                    press: async (key) => {{
                        const el = resolveOne();
                        if (el) el.focus();
                        if (key === 'Enter' && el && el.form) {{
                            if (typeof el.form.requestSubmit === 'function') el.form.requestSubmit();
                            else el.form.submit();
                        }}
                    }},
                    ariaSnapshot: async () => __ariaSnap(resolveOne()),
                }};
            }};
            const page = {{
                url: () => location.href,
                title: async () => document.title,
                content: async () => document.documentElement ? document.documentElement.outerHTML : '',
                evaluate: async (fn, arg) => (typeof fn === 'function' ? await fn(arg) : eval(String(fn))),
                waitForTimeout: (ms) => new Promise((r) => setTimeout(r, Math.min(Math.max(Number(ms) || 0, 0), 30000))),
                waitForSelector: async (sel, opts) => {{
                    const timeout = Math.min(Number((opts && opts.timeout) || 5000), 15000);
                    const start = Date.now();
                    while (Date.now() - start < timeout) {{
                        const el = document.querySelector(sel);
                        if (el) return el;
                        await new Promise((r) => setTimeout(r, 100));
                    }}
                    throw new Error('waitForSelector timed out: ' + sel);
                }},
                locator: (sel) => __makeLocator(sel),
                click: async (sel) => __makeLocator(sel).click(),
                fill: async (sel, val) => __makeLocator(sel).fill(val),
                inputValue: async (sel) => __makeLocator(sel).inputValue(),
                textContent: async (sel) => __makeLocator(sel).textContent(),
                innerText: async (sel) => __makeLocator(sel).innerText(),
                goto: async (u) => {{ location.assign(String(u)); return {{ url: String(u) }}; }},
                ariaSnapshot: async () => __ariaSnap(document.body),
            }};
            const __fn = ({trimmed});
            return await __fn(page);
        }})()"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_key_combo_handles_enter_and_modifier_combos() {
        let enter = parse_key_combo("Enter");
        assert_eq!(enter.key, "Enter");
        assert_eq!(enter.code, "Enter");
        assert_eq!(enter.virtual_key_code, 13);
        assert_eq!(enter.modifiers, 0);
        assert_eq!(enter.text.as_deref(), Some("\r"));
        let down = enter.key_down_params();
        assert_eq!(down["windowsVirtualKeyCode"], 13);
        assert_eq!(down["text"], "\r");

        let ctrl_a = parse_key_combo("Control+a");
        assert_eq!(ctrl_a.key, "a");
        assert_eq!(ctrl_a.code, "KeyA");
        assert_eq!(ctrl_a.virtual_key_code, 65);
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.text, None);
        assert_eq!(ctrl_a.commands, Some(vec!["selectAll".to_owned()]));

        let shift_tab = parse_key_combo("Shift+Tab");
        assert_eq!(shift_tab.key, "Tab");
        assert_eq!(shift_tab.virtual_key_code, 9);
        assert_eq!(shift_tab.modifiers, 8);
    }

    #[test]
    fn is_function_handler_code_distinguishes_handlers_from_expressions() {
        assert!(is_function_handler_code(
            "async (page) => { return await page.title(); }"
        ));
        assert!(is_function_handler_code("page => page.url()"));
        assert!(is_function_handler_code("async () => 42"));
        assert!(is_function_handler_code("function(page) { return 1; }"));
        assert!(!is_function_handler_code("1 + 1"));
        assert!(!is_function_handler_code(
            "(location && location.hostname) ? String(location.hostname) : ''"
        ));

        assert_eq!(build_run_code_expression("1 + 1"), "1 + 1");
        let wrapped = build_run_code_expression("async (page) => page.url()");
        assert!(wrapped.contains("const page ="));
        assert!(wrapped.contains("return await __fn(page);"));
    }

    #[test]
    fn locate_and_select_scripts_contain_expected_fallbacks() {
        let loc = build_locate_target_script("button[type=\"submit\"]");
        assert!(loc.contains("document.querySelector(q)"));
        assert!(loc.contains("scrollIntoView"));
        assert!(loc.contains("getBoundingClientRect"));

        let sel = build_select_option_script("#plan", &["pro".to_owned()]);
        assert!(sel.contains("selectedValues"));
        assert!(sel.contains("new Event('change'"));

        assert_eq!(parse_numeric_node_id("235"), Some(235));
        assert_eq!(parse_numeric_node_id("input[name=x]"), None);
        assert_eq!(parse_numeric_node_id("0"), None);
    }
}
