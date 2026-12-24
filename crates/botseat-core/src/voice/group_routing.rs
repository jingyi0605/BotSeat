//! Multi-bot group voice routing: collective phrases, homophone folding, substring dedup,
//! `@mention` relay parsing (with sole-partner fallback), and addressed-turn detection (`FP-069`).

use uuid::Uuid;

pub const MAX_GROUP_VOICE_PARTICIPANTS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceParticipant {
    pub bot_id: Uuid,
    pub name: String,
    pub ordinal: i32,
}

/// Resolve ordered responder bot IDs from a group voice transcript (`FP-069`).
///
/// Priority:
/// 1. Collective Chinese / word-boundary English phrases -> all participants in ordinal order.
/// 2. Explicit participant name matches (non-ASCII whitespace-stripped + homophone-folded substring,
///    or ASCII case-insensitive word-boundary match), removing shorter names contained in a longer match.
/// 3. Fallback -> `[default_bot_id]` (if present in participants, else first participant).
pub fn resolve_voice_responders(
    text: &str,
    participants: &[VoiceParticipant],
    default_bot_id: Uuid,
) -> Vec<Uuid> {
    if participants.is_empty() {
        return Vec::new();
    }

    let mut ordered = participants.to_vec();
    ordered.sort_by_key(|p| (p.ordinal, p.bot_id));

    if contains_collective_address(text) {
        return ordered.into_iter().map(|p| p.bot_id).collect();
    }

    let folded_text = fold_zh_homophones(&strip_whitespace_and_punct(text));
    let lower_text = text.to_lowercase();

    let mut matched: Vec<(&VoiceParticipant, String, usize)> = Vec::new();
    for p in &ordered {
        let name_trimmed = p.name.trim();
        if name_trimmed.is_empty() {
            continue;
        }
        let is_ascii_only = name_trimmed.is_ascii();
        if is_ascii_only {
            let lower_name = name_trimmed.to_ascii_lowercase();
            if let Some(pos) = find_ascii_word_boundary(&lower_text, &lower_name) {
                matched.push((p, lower_name, pos));
            }
        } else {
            let folded_name = fold_zh_homophones(&strip_whitespace_and_punct(name_trimmed));
            if !folded_name.is_empty()
                && let Some(pos) = folded_text.find(&folded_name)
            {
                matched.push((p, folded_name, pos));
            }
        }
    }

    // Remove shorter matched names that are strict substrings of another matched longer name
    // (e.g. if "小明" and "小" both matched because "小明" was spoken, keep only "小明").
    let filtered: Vec<(&VoiceParticipant, usize)> = matched
        .iter()
        .filter(|(cand, cand_key, _)| {
            !matched.iter().any(|(other, other_key, _)| {
                other.bot_id != cand.bot_id
                    && other_key.chars().count() > cand_key.chars().count()
                    && other_key.contains(cand_key.as_str())
            })
        })
        .map(|(p, _, pos)| (*p, *pos))
        .collect();

    if !filtered.is_empty() {
        // Preserve mention order (tie-break by ordinal).
        let mut by_order = filtered;
        by_order.sort_by_key(|(p, pos)| (*pos, p.ordinal, p.bot_id));
        let mut out = Vec::with_capacity(by_order.len());
        for (p, _) in by_order {
            if !out.contains(&p.bot_id) {
                out.push(p.bot_id);
            }
        }
        return out;
    }

    if ordered.iter().any(|p| p.bot_id == default_bot_id) {
        vec![default_bot_id]
    } else {
        vec![ordered[0].bot_id]
    }
}

/// Resolve responder bot IDs in a `coordinated` group voice room:
/// - Collective phrases wake all participants.
/// - Explicitly named participants wake those participants.
/// - Otherwise follow `wake_policy`: `"all_turns"` wakes all participants; `"chief_first"`
///   wakes `coordinator_bot_id` (if participating) else falls back to `default_bot_id`.
pub fn resolve_coordinated_voice_responders(
    text: &str,
    participants: &[VoiceParticipant],
    coordinator_bot_id: Option<Uuid>,
    wake_policy: &str,
    default_bot_id: Uuid,
) -> Vec<Uuid> {
    if participants.is_empty() {
        return Vec::new();
    }
    let mut ordered = participants.to_vec();
    ordered.sort_by_key(|p| (p.ordinal, p.bot_id));

    if contains_collective_address(text) {
        return ordered.into_iter().map(|p| p.bot_id).collect();
    }

    // Check explicit participant mentions first (reusing the same matching logic).
    let explicit = find_explicit_voice_matches(text, &ordered);
    if !explicit.is_empty() {
        return explicit;
    }

    if wake_policy == "all_turns" {
        return ordered.into_iter().map(|p| p.bot_id).collect();
    }

    if let Some(coord_id) = coordinator_bot_id
        && ordered.iter().any(|p| p.bot_id == coord_id)
    {
        return vec![coord_id];
    }

    if ordered.iter().any(|p| p.bot_id == default_bot_id) {
        vec![default_bot_id]
    } else {
        vec![ordered[0].bot_id]
    }
}

fn find_explicit_voice_matches(text: &str, ordered: &[VoiceParticipant]) -> Vec<Uuid> {
    let folded_text = fold_zh_homophones(&strip_whitespace_and_punct(text));
    let lower_text = text.to_lowercase();

    let mut matched: Vec<(&VoiceParticipant, String, usize)> = Vec::new();
    for p in ordered {
        let name_trimmed = p.name.trim();
        if name_trimmed.is_empty() {
            continue;
        }
        let is_ascii_only = name_trimmed.is_ascii();
        if is_ascii_only {
            let lower_name = name_trimmed.to_ascii_lowercase();
            if let Some(pos) = find_ascii_word_boundary(&lower_text, &lower_name) {
                matched.push((p, lower_name, pos));
            }
        } else {
            let folded_name = fold_zh_homophones(&strip_whitespace_and_punct(name_trimmed));
            if !folded_name.is_empty()
                && let Some(pos) = folded_text.find(&folded_name)
            {
                matched.push((p, folded_name, pos));
            }
        }
    }

    let filtered: Vec<(&VoiceParticipant, usize)> = matched
        .iter()
        .filter(|(cand, cand_key, _)| {
            !matched.iter().any(|(other, other_key, _)| {
                other.bot_id != cand.bot_id
                    && other_key.chars().count() > cand_key.chars().count()
                    && other_key.contains(cand_key.as_str())
            })
        })
        .map(|(p, _, pos)| (*p, *pos))
        .collect();

    if filtered.is_empty() {
        return Vec::new();
    }
    let mut by_order = filtered;
    by_order.sort_by_key(|(p, pos)| (*pos, p.ordinal, p.bot_id));
    let mut out = Vec::with_capacity(by_order.len());
    for (p, _) in by_order {
        if !out.contains(&p.bot_id) {
            out.push(p.bot_id);
        }
    }
    out
}

/// Resolve next relay responder(s) from a bot's group voice reply via `@mention` (`FP-069`).
///
/// Excludes `sender_bot_id`. If there is exactly 1 other participant in the room and the reply
/// contains an `@xxx` mention that did not match any known name, automatically maps to that sole partner.
pub fn resolve_relay_responders(
    reply_text: &str,
    sender_bot_id: Uuid,
    participants: &[VoiceParticipant],
) -> Vec<Uuid> {
    let mut others: Vec<&VoiceParticipant> = participants
        .iter()
        .filter(|p| p.bot_id != sender_bot_id)
        .collect();
    others.sort_by_key(|p| (p.ordinal, p.bot_id));

    if others.is_empty() {
        return Vec::new();
    }

    let lower = reply_text.to_lowercase();
    if lower.contains("@all") || reply_text.contains("@所有人") {
        return others.into_iter().map(|p| p.bot_id).collect();
    }

    let folded_reply = fold_zh_homophones(reply_text);
    let mut matched = Vec::new();
    for p in &others {
        let name = p.name.trim();
        if name.is_empty() {
            continue;
        }
        let by_id = format!("@{}", p.bot_id);
        let by_name_lower = format!("@{}", name.to_lowercase());
        let by_name_folded = format!("@{}", fold_zh_homophones(name));
        if lower.contains(&by_id)
            || lower.contains(&by_name_lower)
            || (!name.is_ascii() && folded_reply.contains(&by_name_folded))
        {
            matched.push(p.bot_id);
        }
    }

    if !matched.is_empty() {
        return matched;
    }

    // Sole-partner fallback: room has only 1 other member and reply contains any `@token`.
    if others.len() == 1 && contains_any_at_mention(reply_text) {
        return vec![others[0].bot_id];
    }

    Vec::new()
}

/// Returns `true` when `bot_id` was directly addressed (either explicitly named/relayed or sole target).
pub fn is_addressed_turn(responder_ids: &[Uuid], bot_id: Uuid, explicitly_addressed: bool) -> bool {
    if !responder_ids.contains(&bot_id) {
        return false;
    }
    explicitly_addressed || responder_ids.len() == 1
}

fn contains_collective_address(text: &str) -> bool {
    const ZH_COLLECTIVE: &[&str] = &["所有人", "大家", "你们", "你俩", "两位", "各位", "诸位"];
    if ZH_COLLECTIVE.iter().any(|term| text.contains(term)) {
        return true;
    }

    let lower = text.to_ascii_lowercase();
    const EN_COLLECTIVE: &[&str] = &[
        "everyone",
        "everybody",
        "you two",
        "you both",
        "both of you",
        "you all",
        "all of you",
        "y'all",
    ];
    EN_COLLECTIVE
        .iter()
        .any(|phrase| find_ascii_word_boundary(&lower, phrase).is_some())
}

fn find_ascii_word_boundary(haystack_lower: &str, needle_lower: &str) -> Option<usize> {
    if needle_lower.is_empty() {
        return None;
    }
    let bytes = haystack_lower.as_bytes();
    let n_len = needle_lower.len();
    let mut start = 0usize;
    while let Some(rel) = haystack_lower[start..].find(needle_lower) {
        let idx = start + rel;
        let end = idx + n_len;
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return Some(idx);
        }
        start = idx + 1;
    }
    None
}

fn contains_any_at_mention(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '@' {
            let left_ok = i == 0 || chars[i - 1].is_whitespace() || !chars[i - 1].is_alphanumeric();
            let right_ok = chars
                .get(i + 1)
                .is_some_and(|next| !next.is_whitespace() && !next.is_ascii_punctuation());
            if left_ok && right_ok {
                return true;
            }
        }
    }
    false
}

fn strip_whitespace_and_punct(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !c.is_ascii_punctuation()
                && !matches!(c, '，' | '。' | '！' | '？' | '、' | '：' | '；')
        })
        .collect::<String>()
        .to_lowercase()
}

/// Fold common Mandarin ASR homophones into canonical representative characters so spoken bot
/// names match even when STT produces a homophone character (e.g., "小名"/"小明", "阿离"/"阿狸").
fn fold_zh_homophones(input: &str) -> String {
    const GROUPS: &[&[char]] = &[
        &['小', '晓', '筱', '肖'],
        &['明', '名', '鸣', '铭', '冥'],
        &['红', '宏', '鸿', '洪', '虹'],
        &['丽', '莉', '立', '力', '利', '梨', '狸', '离', '黎', '理'],
        &['文', '雯', '闻', '纹'],
        &['华', '花', '画', '桦'],
        &['智', '志', '致', '治', '知', '之', '织'],
        &['云', '芸', '韵', '运'],
        &['星', '兴', '欣', '心', '新', '辛', '馨'],
        &['林', '琳', '霖', '临', '邻'],
        &['安', '岸', '暗', '按'],
        &['青', '清', '晴', '轻', '倾', '庆'],
        &['白', '百', '柏', '伯'],
        &['飞', '菲', '非', '斐'],
        &['墨', '莫', '默', '末'],
        &['宇', '雨', '语', '羽', '玉', '域'],
        &['辰', '晨', '陈', '沉', '尘'],
        &['杰', '洁', '捷', '节', '结'],
        &['思', '丝', '斯', '司', '私'],
        &['研', '言', '颜', '炎', '严', '演'],
        &['码', '马', '玛', '妈'],
        &['算', '蒜'],
        &['图', '涂', '途', '徒'],
    ];

    input
        .chars()
        .map(|ch| {
            for group in GROUPS {
                if group.contains(&ch) {
                    return group[0];
                }
            }
            ch
        })
        .collect()
}
