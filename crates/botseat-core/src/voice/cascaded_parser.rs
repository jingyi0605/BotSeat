//! Zero-IO incremental line/sentence parser for cascaded voice screen control (`FP-070`).
//!
//! Incrementally parses `SAY:` / plain speech (flushing immediately on sentence punctuation),
//! `ACT: {...}` single-line JSON actions (with tool whitelist & `action`-only `host_screen`
//! shorthand), and `DONE` markers while tolerating Markdown code fences and malformed lines.

use serde_json::{Map, Value};

pub const DEFAULT_ALLOWED_VOICE_TOOLS: &[&str] = &[
    "host_screen",
    "enable_screen_control",
    "refresh_screen_controls",
    "dispatch_background_task",
];

#[derive(Debug, Clone, PartialEq)]
pub struct CascadedAction {
    pub tool: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CascadedParseEvent {
    Speak(String),
    Action(CascadedAction),
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineMode {
    Undecided,
    Say,
    Act,
    IgnoreFence,
}

/// Streaming token-by-token parser for cascaded voice LLM responses.
#[derive(Debug, Clone)]
pub struct CascadedStreamParser {
    allowed_tools: Vec<String>,
    line_buf: String,
    mode: LineMode,
    done_seen: bool,
    say_emitted_len: usize,
}

impl Default for CascadedStreamParser {
    fn default() -> Self {
        Self::new(DEFAULT_ALLOWED_VOICE_TOOLS.iter().copied())
    }
}

impl CascadedStreamParser {
    pub fn new<I, S>(allowed_tools: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            allowed_tools: allowed_tools.into_iter().map(Into::into).collect(),
            line_buf: String::new(),
            mode: LineMode::Undecided,
            done_seen: false,
            say_emitted_len: 0,
        }
    }

    pub const fn saw_done(&self) -> bool {
        self.done_seen
    }

    /// Push an arbitrary UTF-8 delta (even 1 char/byte chunk) and receive any immediately ready
    /// `Speak`, `Action`, or `Done` events.
    pub fn push_delta(&mut self, delta: &str) -> Vec<CascadedParseEvent> {
        let mut events = Vec::new();
        for ch in delta.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                self.finish_current_line(&mut events);
            } else {
                self.line_buf.push(ch);
                self.classify_prefix_if_ready();
                if self.mode == LineMode::Say {
                    self.flush_ready_say_sentences(&mut events, false);
                }
            }
        }
        events
    }

    /// Flush any remaining partial line at end-of-stream.
    pub fn finish(&mut self) -> Vec<CascadedParseEvent> {
        let mut events = Vec::new();
        if !self.line_buf.is_empty() {
            self.finish_current_line(&mut events);
        }
        events
    }

    fn classify_prefix_if_ready(&mut self) {
        if self.mode != LineMode::Undecided {
            return;
        }
        let trimmed_start = self.line_buf.trim_start();
        if trimmed_start.is_empty() {
            return;
        }

        // Check Markdown code fences (``` or ~~~)
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            self.mode = LineMode::IgnoreFence;
            return;
        }

        // Check explicit directives
        if let Some(rest) = strip_directive_prefix(trimmed_start, "SAY") {
            self.line_buf = rest.trim_start().to_owned();
            self.say_emitted_len = 0;
            self.mode = LineMode::Say;
            return;
        }
        if let Some(rest) = strip_directive_prefix(trimmed_start, "ACT") {
            self.line_buf = rest.trim_start().to_owned();
            self.mode = LineMode::Act;
            return;
        }

        // Hold off while the prefix could still turn into SAY:/ACT:/DONE/```/~~~
        if could_be_directive_or_fence_prefix(trimmed_start) {
            return;
        }

        // Plain spoken text without explicit `SAY:` prefix
        self.line_buf = trimmed_start.to_owned();
        self.say_emitted_len = 0;
        self.mode = LineMode::Say;
    }

    fn finish_current_line(&mut self, events: &mut Vec<CascadedParseEvent>) {
        // Resolve undecided line at newline/EOF
        if self.mode == LineMode::Undecided {
            let trimmed = self.line_buf.trim();
            if trimmed.is_empty() || trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                self.reset_line();
                return;
            }
            if trimmed.eq_ignore_ascii_case("DONE") {
                self.done_seen = true;
                events.push(CascadedParseEvent::Done);
                self.reset_line();
                return;
            }
            if let Some(rest) = strip_directive_prefix(trimmed, "SAY") {
                self.line_buf = rest.trim().to_owned();
                self.say_emitted_len = 0;
                self.mode = LineMode::Say;
            } else if let Some(rest) = strip_directive_prefix(trimmed, "ACT") {
                self.line_buf = rest.trim().to_owned();
                self.mode = LineMode::Act;
            } else {
                self.line_buf = trimmed.to_owned();
                self.say_emitted_len = 0;
                self.mode = LineMode::Say;
            }
        }

        match self.mode {
            LineMode::Say => {
                self.flush_ready_say_sentences(events, true);
            }
            LineMode::Act => {
                if let Some(act) = parse_act_json(self.line_buf.trim(), &self.allowed_tools) {
                    events.push(CascadedParseEvent::Action(act));
                }
            }
            LineMode::IgnoreFence | LineMode::Undecided => {}
        }
        self.reset_line();
    }

    fn flush_ready_say_sentences(
        &mut self,
        events: &mut Vec<CascadedParseEvent>,
        flush_tail: bool,
    ) {
        loop {
            let remaining = &self.line_buf[self.say_emitted_len..];
            if remaining.is_empty() {
                break;
            }

            if let Some(rel_end) = find_sentence_break(remaining) {
                let piece = remaining[..rel_end].trim();
                self.say_emitted_len += rel_end;
                if !piece.is_empty() {
                    events.push(CascadedParseEvent::Speak(piece.to_owned()));
                }
            } else if flush_tail {
                let piece = remaining.trim();
                self.say_emitted_len = self.line_buf.len();
                if !piece.is_empty() {
                    events.push(CascadedParseEvent::Speak(piece.to_owned()));
                }
                break;
            } else {
                break;
            }
        }
    }

    fn reset_line(&mut self) {
        self.line_buf.clear();
        self.mode = LineMode::Undecided;
        self.say_emitted_len = 0;
    }
}

fn strip_directive_prefix<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    if s.len() <= tag.len() {
        return None;
    }
    let head = s.get(..tag.len())?;
    if !head.eq_ignore_ascii_case(tag) {
        return None;
    }
    let after = &s[tag.len()..];
    if let Some(rest) = after.strip_prefix(':') {
        Some(rest)
    } else {
        after.strip_prefix('：')
    }
}

fn could_be_directive_or_fence_prefix(s: &str) -> bool {
    let upper = s.to_ascii_uppercase();
    let targets = ["SAY:", "SAY：", "ACT:", "ACT：", "DONE", "```", "~~~"];
    if upper.len() >= 5 {
        return false;
    }
    targets.iter().any(|t| t.starts_with(&upper))
}

fn find_sentence_break(s: &str) -> Option<usize> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    for i in 0..chars.len() {
        let (byte_idx, ch) = chars[i];
        let prev = if i > 0 { Some(chars[i - 1].1) } else { None };
        let next = chars.get(i + 1).map(|(_, c)| *c);
        match ch {
            '。' | '！' | '？' | '!' | '?' | '；' | ';' => {
                return Some(byte_idx + ch.len_utf8());
            }
            '.' => {
                let decimal = prev.is_some_and(|c| c.is_ascii_digit())
                    && next.is_some_and(|c| c.is_ascii_digit());
                if !decimal && next.is_some_and(char::is_whitespace) {
                    return Some(byte_idx + ch.len_utf8());
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_act_json(raw: &str, allowed_tools: &[String]) -> Option<CascadedAction> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;

    let explicit_tool = obj
        .get("tool")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let tool = match explicit_tool {
        Some(t) => t,
        None if obj.get("action").and_then(Value::as_str).is_some() => "host_screen".to_owned(),
        None => return None,
    };

    if !allowed_tools.iter().any(|a| a == &tool) {
        return None;
    }

    // Extract args: if explicit `args` object exists, use it; otherwise pass remaining fields.
    let args = if let Some(inner) = obj.get("args").and_then(Value::as_object) {
        Value::Object(inner.clone())
    } else {
        let mut clean = Map::new();
        for (k, v) in obj {
            if k != "tool" && k != "name" {
                clean.insert(k.clone(), v.clone());
            }
        }
        Value::Object(clean)
    };

    Some(CascadedAction { tool, args })
}
