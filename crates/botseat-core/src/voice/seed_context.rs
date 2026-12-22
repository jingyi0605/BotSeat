//! Budget-bounded context seeder for `RealtimeVoiceBrain` (`GeminiLiveSession` & `CascadedVoiceBrain`).
//!
//! Enforces:
//! - `system_instruction` <= 3,500 chars (persona <= 1,200 + capabilities <= 400 + memory <= 1,500 + rules <= 800)
//! - history `turns` <= 4,500 chars and <= 20 turns (from up to 30 most recent messages)
//! - noise cleaning (tool JSON, >120-char code blocks, base64 images)
//! - single-message >600-char truncation into head 400 + `…` + tail 180
//! - consecutive same-role turn merging.

use serde::{Deserialize, Serialize};

pub const LIVE_VOICE_MAX_SYSTEM_CHARS: usize = 3_500;
pub const LIVE_VOICE_MAX_PERSONA_CHARS: usize = 1_200;
pub const LIVE_VOICE_MAX_CAPABILITIES_CHARS: usize = 400;
pub const LIVE_VOICE_MAX_MEMORY_CHARS: usize = 1_500;
pub const LIVE_VOICE_MAX_RULES_CHARS: usize = 800;
pub const LIVE_VOICE_MAX_MEMORY_ITEMS: usize = 20;

pub const LIVE_VOICE_MAX_INPUT_HISTORY_SCAN: usize = 30;
pub const LIVE_VOICE_MAX_HISTORY_TURNS: usize = 20;
pub const LIVE_VOICE_MAX_HISTORY_CHARS: usize = 4_500;
pub const LIVE_VOICE_MAX_MESSAGE_CHARS: usize = 600;
pub const LIVE_VOICE_TRUNCATE_HEAD_CHARS: usize = 400;
pub const LIVE_VOICE_TRUNCATE_TAIL_CHARS: usize = 180;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveVoiceSeedMessage {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct LiveVoiceSeedInput {
    pub persona: String,
    pub capabilities_summary: String,
    pub memory_items: Vec<String>,
    pub rules: String,
    pub recent_messages: Vec<LiveVoiceSeedMessage>,
    pub prefer_zh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveVoiceSeedContext {
    pub system_instruction: String,
    pub turns: Vec<LiveVoiceSeedMessage>,
}

pub fn build_live_voice_seed_context(input: &LiveVoiceSeedInput) -> LiveVoiceSeedContext {
    let persona = truncate_chars(input.persona.trim(), LIVE_VOICE_MAX_PERSONA_CHARS);
    let capabilities = truncate_chars(
        input.capabilities_summary.trim(),
        LIVE_VOICE_MAX_CAPABILITIES_CHARS,
    );

    let mut memory_lines = String::new();
    for item in input
        .memory_items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .take(LIVE_VOICE_MAX_MEMORY_ITEMS)
    {
        let candidate = if memory_lines.is_empty() {
            format!("- {item}")
        } else {
            format!("\n- {item}")
        };
        if memory_lines.chars().count() + candidate.chars().count() > LIVE_VOICE_MAX_MEMORY_CHARS {
            break;
        }
        memory_lines.push_str(&candidate);
    }

    let mut rules_full = input.rules.trim().to_owned();
    let has_zh = input.prefer_zh
        || contains_cjk(&persona)
        || input.recent_messages.iter().any(|m| contains_cjk(&m.text));
    if has_zh && !rules_full.contains("简体中文") {
        if !rules_full.is_empty() {
            rules_full.push('\n');
        }
        rules_full.push_str("请使用自然口语化的简体中文回复。");
    }
    let rules = truncate_chars(&rules_full, LIVE_VOICE_MAX_RULES_CHARS);

    let mut sections = Vec::new();
    if !persona.is_empty() {
        sections.push(format!("[Persona]\n{persona}"));
    }
    if !capabilities.is_empty() {
        sections.push(format!("[Capabilities]\n{capabilities}"));
    }
    if !memory_lines.is_empty() {
        sections.push(format!("[Memory]\n{memory_lines}"));
    }
    if !rules.is_empty() {
        sections.push(format!("[Rules]\n{rules}"));
    }

    let system_instruction = truncate_chars(&sections.join("\n\n"), LIVE_VOICE_MAX_SYSTEM_CHARS);

    // Take up to 30 most recent messages, clean & merge consecutive same-role messages, then keep
    // the newest turns within 20 turns and 4,500 chars.
    let start_idx = input
        .recent_messages
        .len()
        .saturating_sub(LIVE_VOICE_MAX_INPUT_HISTORY_SCAN);
    let mut cleaned: Vec<LiveVoiceSeedMessage> = Vec::new();

    for msg in &input.recent_messages[start_idx..] {
        let role = match msg.role.trim().to_ascii_lowercase().as_str() {
            "user" => "user",
            "assistant" | "model" => "assistant",
            _ => continue,
        };
        let sanitized = clean_history_text(&msg.text);
        if sanitized.is_empty() {
            continue;
        }
        let bounded = truncate_head_tail(
            &sanitized,
            LIVE_VOICE_MAX_MESSAGE_CHARS,
            LIVE_VOICE_TRUNCATE_HEAD_CHARS,
            LIVE_VOICE_TRUNCATE_TAIL_CHARS,
        );
        if let Some(last) = cleaned.last_mut()
            && last.role == role
        {
            let combined = format!("{}\n{}", last.text, bounded);
            last.text = truncate_head_tail(
                &combined,
                LIVE_VOICE_MAX_MESSAGE_CHARS,
                LIVE_VOICE_TRUNCATE_HEAD_CHARS,
                LIVE_VOICE_TRUNCATE_TAIL_CHARS,
            );
            continue;
        }
        cleaned.push(LiveVoiceSeedMessage {
            role: role.to_owned(),
            text: bounded,
        });
    }

    // Select from the tail (newest first) within turn count & total char budget, then reverse.
    let mut selected_rev = Vec::new();
    let mut total_chars = 0usize;
    for msg in cleaned.into_iter().rev() {
        if selected_rev.len() >= LIVE_VOICE_MAX_HISTORY_TURNS {
            break;
        }
        let len = msg.text.chars().count();
        if total_chars + len > LIVE_VOICE_MAX_HISTORY_CHARS {
            let remaining = LIVE_VOICE_MAX_HISTORY_CHARS.saturating_sub(total_chars);
            if remaining >= 40 && selected_rev.is_empty() {
                selected_rev.push(LiveVoiceSeedMessage {
                    role: msg.role,
                    text: truncate_chars(&msg.text, remaining),
                });
            }
            break;
        }
        total_chars += len;
        selected_rev.push(msg);
    }
    selected_rev.reverse();

    LiveVoiceSeedContext {
        system_instruction,
        turns: selected_rev,
    }
}

fn clean_history_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_fence = false;
    let mut fence_buf = String::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if in_fence {
                if fence_buf.chars().count() > 120 {
                    append_line(&mut out, "[代码片段已省略]");
                } else {
                    append_line(&mut out, fence_buf.trim());
                }
                fence_buf.clear();
                in_fence = false;
            } else {
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            if !fence_buf.is_empty() {
                fence_buf.push('\n');
            }
            fence_buf.push_str(line);
            continue;
        }

        // Strip inline base64 data URIs.
        if trimmed.contains("data:image/") && trimmed.contains(";base64,") {
            append_line(&mut out, "[图片]");
            continue;
        }
        if trimmed.contains("data:application/") && trimmed.contains(";base64,") {
            append_line(&mut out, "[文件]");
            continue;
        }

        // Skip raw tool call / result JSON blobs.
        if trimmed.starts_with('{')
            && trimmed.ends_with('}')
            && (trimmed.contains("\"tool\"")
                || trimmed.contains("\"tool_call\"")
                || trimmed.contains("\"toolCallId\"")
                || trimmed.contains("\"controlVersion\""))
        {
            continue;
        }

        if !trimmed.is_empty() {
            append_line(&mut out, trimmed);
        }
    }

    if in_fence && !fence_buf.is_empty() {
        if fence_buf.chars().count() > 120 {
            append_line(&mut out, "[代码片段已省略]");
        } else {
            append_line(&mut out, fence_buf.trim());
        }
    }

    out.trim().to_owned()
}

fn append_line(buf: &mut String, line: &str) {
    if line.is_empty() {
        return;
    }
    if !buf.is_empty() {
        buf.push('\n');
    }
    buf.push_str(line);
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    s.chars().take(max_chars).collect()
}

fn truncate_head_tail(s: &str, max_chars: usize, head: usize, tail: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    let head_part: String = s.chars().take(head).collect();
    let tail_part: String = s.chars().skip(count.saturating_sub(tail)).collect();
    format!("{head_part}…{tail_part}")
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}
