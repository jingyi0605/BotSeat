//! Silent reply sentinel detection, leading self-talk stripping, and streaming preview holdback (`FP-030`).

pub const MAX_REPLY_PREVIEW_CHARS: usize = 8_000;
const MAX_SILENT_NOTE_CHARS: usize = 120;

/// Exact case-insensitive silent reply sentinels that suppress message persistence completely.
const EXACT_SILENT_SENTINELS: &[&str] = &[
    "no_reply",
    "noreply",
    "no reply",
    "(pass)",
    "（pass）",
    "(no reply)",
    "（no reply）",
    "(no_reply)",
    "（no_reply）",
    "(silent)",
    "（silent）",
    "(skip)",
    "（skip）",
    "（跳过）",
    "（静默）",
    "（无需回复）",
    "（不回复）",
    "无需回复",
];

/// Keywords inside standalone short parentheticals `( ... )` or `（ ... ）` (≤120 chars)
/// indicating internal silent self-talk rather than user-facing speech.
const SILENT_NOTE_MARKERS: &[&str] = &[
    "no change",
    "no update",
    "nothing new",
    "no reply",
    "no_reply",
    "already reported",
    "already sent",
    "duplicate",
    "skipping",
    "passing",
    "stay silent",
    "staying silent",
    "silent",
    "suppress",
    "pass.",
    "pass",
    "不重复",
    "刚报过",
    "无需回复",
    "不回复",
    "没有变化",
    "无变化",
    "略过",
    "跳过",
    "静默",
    "已发送",
    "已汇报",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SilentReplyResult {
    /// Entire output is silent and must be suppressed (never persisted or pushed).
    Suppressed,
    /// User-visible text after stripping any leading silent parenthetical note.
    Deliver(String),
}

fn is_silent_parenthetical_content(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_SILENT_NOTE_CHARS {
        return false;
    }
    let lower = trimmed.to_lowercase();
    SILENT_NOTE_MARKERS.iter().any(|m| lower.contains(m))
}

/// Try to split a leading `(...)` or `（...）` block at the very start of `text`.
/// Returns `Some((inner, remainder))` when matched cleanly.
fn split_leading_parenthetical(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start();
    let (open_len, close_char) = if trimmed.starts_with('(') {
        (1, ')')
    } else if trimmed.starts_with('（') {
        ('（'.len_utf8(), '）')
    } else {
        return None;
    };

    let after_open = &trimmed[open_len..];
    let close_idx = after_open.find(close_char)?;
    let inner = &after_open[..close_idx];
    let rest = &after_open[close_idx + close_char.len_utf8()..];
    Some((inner, rest))
}

/// Sanitize a completed model reply:
/// - Suppresses exact silent sentinels (`NO_REPLY`, `(pass)`, etc.)
/// - Suppresses standalone short EN/ZH parenthetical self-talk (`(no change.)`, `（这条刚报过，不重复。）`)
/// - Strips leading silent parenthetical notes while keeping real user-facing text afterward
pub fn sanitize_silent_reply_text(raw: &str) -> SilentReplyResult {
    let mut current = raw.trim();
    if current.is_empty() {
        return SilentReplyResult::Suppressed;
    }

    let lower = current.to_lowercase();
    if EXACT_SILENT_SENTINELS.contains(&lower.as_str()) {
        return SilentReplyResult::Suppressed;
    }

    // Strip one or more leading silent parenthetical notes
    loop {
        if let Some((inner, rest)) = split_leading_parenthetical(current)
            && is_silent_parenthetical_content(inner)
        {
            current = rest.trim_start();
            if current.is_empty() {
                return SilentReplyResult::Suppressed;
            }
            let lower_rest = current.to_lowercase();
            if EXACT_SILENT_SENTINELS.contains(&lower_rest.as_str()) {
                return SilentReplyResult::Suppressed;
            }
            continue;
        }
        break;
    }

    // Also strip leading `NO_REPLY` followed by newline/whitespace if the model accidentally prefixed it
    for prefix in ["NO_REPLY", "no_reply"] {
        if let Some(rest) = current.strip_prefix(prefix) {
            let trimmed_rest = rest.trim();
            if trimmed_rest.is_empty() {
                return SilentReplyResult::Suppressed;
            }
            if rest.starts_with(char::is_whitespace) {
                current = trimmed_rest;
            }
        }
    }

    if current.is_empty() {
        SilentReplyResult::Suppressed
    } else {
        SilentReplyResult::Deliver(current.to_owned())
    }
}

/// Streaming holdback predicate: returns `true` while an accumulated streaming prefix might still
/// turn out to be a silent sentinel or leading silent parenthetical note, preventing flicker
/// in live reply previews or TTS narration.
pub fn may_be_silent_reply_prefix(accumulated: &str) -> bool {
    let trimmed = accumulated.trim_start();
    if trimmed.is_empty() {
        return true;
    }

    let lower = trimmed.to_lowercase();
    // Potential prefix of any exact sentinel (e.g., "NO_", "NO_RE", "(pa")
    if EXACT_SILENT_SENTINELS
        .iter()
        .any(|s| s.starts_with(&lower) || lower == *s)
    {
        return true;
    }

    // Unclosed leading parenthetical within the 120-char silent note bound
    if trimmed.starts_with('(') || trimmed.starts_with('（') {
        if let Some((inner, rest)) = split_leading_parenthetical(trimmed) {
            // Closed parenthetical: if it IS a silent note and nothing non-whitespace follows yet,
            // keep holding back until either real text arrives or message ends.
            if is_silent_parenthetical_content(inner) {
                return rest.trim().is_empty() || may_be_silent_reply_prefix(rest);
            }
            return false;
        }
        // Still inside opening paren: hold back up to MAX_SILENT_NOTE_CHARS + 2
        return trimmed.chars().count() <= MAX_SILENT_NOTE_CHARS + 2;
    }

    false
}

/// Truncate live reply preview text safely at UTF-8 char boundary up to `MAX_REPLY_PREVIEW_CHARS`.
pub fn truncate_reply_preview(text: &str) -> String {
    text.chars().take(MAX_REPLY_PREVIEW_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_exact_sentinels_and_en_zh_parenthetical_self_talk() {
        assert_eq!(
            sanitize_silent_reply_text("NO_REPLY"),
            SilentReplyResult::Suppressed
        );
        assert_eq!(
            sanitize_silent_reply_text("  (pass)  "),
            SilentReplyResult::Suppressed
        );
        assert_eq!(
            sanitize_silent_reply_text("(no change.)"),
            SilentReplyResult::Suppressed
        );
        assert_eq!(
            sanitize_silent_reply_text("（这条刚报过，不重复。）"),
            SilentReplyResult::Suppressed
        );
        assert_eq!(
            sanitize_silent_reply_text("（无需回复）"),
            SilentReplyResult::Suppressed
        );
    }

    #[test]
    fn strips_leading_silent_note_but_keeps_real_content() {
        assert_eq!(
            sanitize_silent_reply_text("(already sent earlier) Here is the new summary."),
            SilentReplyResult::Deliver("Here is the new summary.".to_owned())
        );
        assert_eq!(
            sanitize_silent_reply_text("（无变化，仅补充说明）请查收最终报告。"),
            SilentReplyResult::Deliver("请查收最终报告。".to_owned())
        );
        // Normal parenthetical that is NOT silent self-talk must remain untouched
        assert_eq!(
            sanitize_silent_reply_text("(Note: prices are in USD) Total is $42."),
            SilentReplyResult::Deliver("(Note: prices are in USD) Total is $42.".to_owned())
        );
    }

    #[test]
    fn holds_back_streaming_prefixes_that_might_be_silent() {
        assert!(may_be_silent_reply_prefix(""));
        assert!(may_be_silent_reply_prefix("NO"));
        assert!(may_be_silent_reply_prefix("NO_REP"));
        assert!(may_be_silent_reply_prefix("NO_REPLY"));
        assert!(may_be_silent_reply_prefix("(no chan"));
        assert!(may_be_silent_reply_prefix("（这条刚报过"));
        assert!(may_be_silent_reply_prefix("（这条刚报过，不重复。）"));
        assert!(!may_be_silent_reply_prefix("Hello, here is your update."));
        assert!(!may_be_silent_reply_prefix("(Note: USD) Total is $42."));
        assert!(!may_be_silent_reply_prefix(
            "(no change.) Actually here is the real reply."
        ));
    }

    #[test]
    fn truncates_reply_preview_at_8000_chars() {
        let long = "中".repeat(9_000);
        assert_eq!(truncate_reply_preview(&long).chars().count(), 8_000);
    }
}
