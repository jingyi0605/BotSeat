//! Zero-latency model-free emergency stop phrase detection (`<200ms`) and high-frequency
//! instant screen commands (`FP-070`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstantScreenKey {
    Undo,
    Enter,
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstantScreenCommand {
    Scroll {
        direction: ScrollDirection,
        amount: i32,
    },
    Key {
        key: InstantScreenKey,
    },
}

/// Returns `true` when `text` matches a model-free emergency stop phrase (`<= 6` CJK/normalized chars).
pub fn match_emergency_stop_phrase(text: &str) -> bool {
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|c| !is_strip_punct(*c))
        .collect();
    if cleaned.is_empty() {
        return false;
    }

    let lower = cleaned.to_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();

    // Chinese stop phrases (hard length cap <= 6 chars to avoid false triggers in long sentences).
    if compact.chars().count() <= 6 {
        const ZH_STOPS: &[&str] = &[
            "停",
            "停停",
            "停止",
            "停一下",
            "停下来",
            "停手",
            "别动",
            "别点了",
            "不要动",
            "住手",
            "暂停",
            "先停",
            "先停下",
            "停下",
            "别操作了",
            "停止操作",
        ];
        if ZH_STOPS.contains(&compact.as_str()) {
            return true;
        }
    }

    // English stop phrases (bounded length).
    let en_norm = collapse_ascii_ws(&lower);
    if en_norm.len() <= 12 {
        const EN_STOPS: &[&str] = &[
            "stop", "stop it", "stop now", "halt", "freeze", "abort", "cancel", "hold on",
        ];
        if EN_STOPS.contains(&en_norm.as_str()) {
            return true;
        }
    }

    false
}

/// Debounce window (ms) for partial emergency stop phrases:
/// - `0ms` when final or punctuated
/// - `90ms` while speaking or acting
/// - `160ms` while idle
pub const fn emergency_stop_debounce_ms(
    is_final_or_punctuated: bool,
    is_speaking_or_acting: bool,
) -> u64 {
    if is_final_or_punctuated {
        0
    } else if is_speaking_or_acting {
        90
    } else {
        160
    }
}

/// Match high-frequency local instant screen commands (scroll up/down, undo, enter, back).
pub fn parse_instant_screen_command(text: &str) -> Option<InstantScreenCommand> {
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|c| !is_strip_punct(*c))
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let lower = collapse_ascii_ws(&cleaned.to_lowercase());
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();

    if compact.chars().count() > 12 {
        return None;
    }

    const SCROLL_UP_ZH: &[&str] = &[
        "向上滚",
        "向上滚动",
        "往上滚",
        "往上滚动",
        "往上滑",
        "向上滑",
        "上翻",
        "往上翻",
    ];
    const SCROLL_UP_EN: &[&str] = &["scroll up", "page up"];
    if SCROLL_UP_ZH.contains(&compact.as_str()) || SCROLL_UP_EN.contains(&lower.as_str()) {
        return Some(InstantScreenCommand::Scroll {
            direction: ScrollDirection::Up,
            amount: 5,
        });
    }

    const SCROLL_DOWN_ZH: &[&str] = &[
        "向下滚",
        "向下滚动",
        "往下滚",
        "往下滚动",
        "往下滑",
        "向下滑",
        "下翻",
        "往下翻",
    ];
    const SCROLL_DOWN_EN: &[&str] = &["scroll down", "page down"];
    if SCROLL_DOWN_ZH.contains(&compact.as_str()) || SCROLL_DOWN_EN.contains(&lower.as_str()) {
        return Some(InstantScreenCommand::Scroll {
            direction: ScrollDirection::Down,
            amount: 5,
        });
    }

    const UNDO_ZH: &[&str] = &["撤销", "撤回", "撤销一下"];
    const UNDO_EN: &[&str] = &["undo"];
    if UNDO_ZH.contains(&compact.as_str()) || UNDO_EN.contains(&lower.as_str()) {
        return Some(InstantScreenCommand::Key {
            key: InstantScreenKey::Undo,
        });
    }

    const ENTER_ZH: &[&str] = &["回车", "按回车", "按下回车", "敲回车"];
    const ENTER_EN: &[&str] = &["enter", "press enter", "hit enter", "return"];
    if ENTER_ZH.contains(&compact.as_str()) || ENTER_EN.contains(&lower.as_str()) {
        return Some(InstantScreenCommand::Key {
            key: InstantScreenKey::Enter,
        });
    }

    const BACK_ZH: &[&str] = &["返回", "后退", "退回", "返回上一页", "上一页"];
    const BACK_EN: &[&str] = &["back", "go back"];
    if BACK_ZH.contains(&compact.as_str()) || BACK_EN.contains(&lower.as_str()) {
        return Some(InstantScreenCommand::Key {
            key: InstantScreenKey::Back,
        });
    }

    None
}

fn is_strip_punct(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | '!' | '?' | ';' | ':' | '。' | '，' | '！' | '？' | '；' | '：' | '、'
    )
}

fn collapse_ascii_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
