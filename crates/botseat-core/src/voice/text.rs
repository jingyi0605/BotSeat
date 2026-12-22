//! Pure voice text utilities: filler-word filtering, `@mention` stripping for TTS,
//! unspoken remainder diffing, 160-codepoint sentence splitting, and speech summarization.

/// Returns `true` when `text` carries meaningful semantic speech rather than noise or pure fillers.
pub fn is_meaningful_transcript(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }

    // Strip punctuation and spaces to inspect actual tokens.
    let cleaned: String = trimmed
        .chars()
        .filter(|c| !is_voice_punctuation(*c) && !c.is_whitespace())
        .collect();
    if cleaned.is_empty() {
        return false;
    }

    // Always allow digits (e.g., "1", "2", "3").
    if cleaned.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }

    // Always allow meaningful short single-character Chinese confirmations/commands.
    const SHORT_MEANINGFUL_ZH: &[char] = &[
        '好', '对', '是', '不', '停', '行', '要', '别', '走', '开', '关', '点', '按', '回', '退',
        '滚', '上', '下', '左', '右', '看', '说', '查', '搜', '发', '写', '改', '删', '等', '换',
    ];
    let char_count = cleaned.chars().count();
    if char_count == 1
        && let Some(ch) = cleaned.chars().next()
        && SHORT_MEANINGFUL_ZH.contains(&ch)
    {
        return true;
    }

    // Pure Chinese interjection characters (including repeated forms like "嗯嗯", "啊啊啊").
    const ZH_FILLER_CHARS: &[char] = &[
        '嗯', '呃', '额', '啊', '哦', '喔', '噢', '诶', '唉', '哎', '唔', '哼', '哈', '咳', '嘿',
        '喂', '嘛', '呀', '呐', '呢', '吧',
    ];
    if cleaned.chars().all(|c| ZH_FILLER_CHARS.contains(&c)) {
        return false;
    }

    // Split English / ASCII tokens and filter pure filler interjections.
    let lower = trimmed.to_ascii_lowercase();
    let tokens: Vec<String> = lower
        .split(|c: char| c.is_whitespace() || is_voice_punctuation(c))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();

    if tokens.is_empty() {
        return false;
    }

    const EN_FILLERS: &[&str] = &[
        "uh", "uhh", "uhhh", "um", "umm", "ummm", "hm", "hmm", "hmmm", "mm", "mmm", "mhm", "ah",
        "ahh", "oh", "ohh", "er", "err", "erm", "huh", "eh", "ha", "haha", "ugh",
    ];
    if tokens.iter().all(|t| EN_FILLERS.contains(&t.as_str())) {
        return false;
    }

    // Single isolated ASCII letter noise (like "a", "s", "k") is noise unless it's a digit (already allowed).
    if char_count == 1 && cleaned.is_ascii() {
        return false;
    }

    true
}

fn is_voice_punctuation(c: char) -> bool {
    matches!(
        c,
        '.' | ','
            | '!'
            | '?'
            | ';'
            | ':'
            | '"'
            | '\''
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '-'
            | '_'
            | '/'
            | '\\'
            | '~'
            | '`'
            | '。'
            | '，'
            | '、'
            | '！'
            | '？'
            | '；'
            | '：'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '（'
            | '）'
            | '【'
            | '】'
            | '—'
            | '…'
            | '·'
    )
}

/// Remove `@BotName` / `@mention` prefixes before sending group speech to TTS (`FP-069`).
pub fn strip_voice_mentions(text: &str, participant_names: &[&str]) -> String {
    let mut out = text.to_owned();

    // First remove longer known participant names explicitly (supports names with spaces).
    let mut sorted_names: Vec<&str> = participant_names
        .iter()
        .copied()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    sorted_names.sort_by_key(|n| std::cmp::Reverse(n.chars().count()));

    for name in sorted_names {
        let needle = format!("@{name}");
        out = remove_case_insensitive_mention(&out, &needle);
    }

    // Also remove any remaining standalone `@token` mentions (e.g. `@all`, `@所有人`, `@Alice`).
    let chars: Vec<char> = out.chars().collect();
    let mut result = String::with_capacity(out.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@'
            && (i == 0 || chars[i - 1].is_whitespace() || is_voice_punctuation(chars[i - 1]))
        {
            let mut j = i + 1;
            while j < chars.len() && !chars[j].is_whitespace() && !is_voice_punctuation(chars[j]) {
                j += 1;
            }
            if j > i + 1 {
                // Skip optional trailing colon/comma right after the mention.
                if j < chars.len() && matches!(chars[j], ':' | '：' | ',' | '，') {
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }

    collapse_spaces(&result)
}

fn remove_case_insensitive_mention(input: &str, needle: &str) -> String {
    let lower_in = input.to_lowercase();
    let lower_needle = needle.to_lowercase();
    if lower_needle.is_empty() || !lower_in.contains(&lower_needle) {
        return input.to_owned();
    }

    // Operate on char indices to avoid any byte-offset mismatch when Unicode case-folding changes byte lengths.
    let in_chars: Vec<char> = input.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    let n_len = needle_chars.len();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < in_chars.len() {
        if i + n_len <= in_chars.len() {
            let matches = in_chars[i..i + n_len]
                .iter()
                .zip(needle_chars.iter())
                .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()));
            if matches {
                let mut next = i + n_len;
                if next < in_chars.len() && matches!(in_chars[next], ':' | '：' | ',' | '，') {
                    next += 1;
                }
                i = next;
                continue;
            }
        }
        out.push(in_chars[i]);
        i += 1;
    }
    out
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

/// Compute the unspoken tail of `full_text` after `spoken_raw` has already been streamed to TTS (`FP-069`).
///
/// Guarantees zero duplicate reading when `SendToUserSpeech` has already spoken a prefix of the
/// final persisted message.
pub fn unspoken_remainder(full_text: &str, spoken_raw: &str) -> Option<String> {
    let full = full_text.trim();
    if full.is_empty() {
        return None;
    }
    let spoken = spoken_raw.trim();
    if spoken.is_empty() {
        return Some(full.to_owned());
    }
    if full == spoken {
        return None;
    }

    // Direct prefix match
    if let Some(rest) = full.strip_prefix(spoken) {
        let rest_trimmed = rest.trim();
        return (!rest_trimmed.is_empty()).then(|| rest_trimmed.to_owned());
    }

    // Normalized whitespace-collapsed prefix match: walk both strings skipping whitespace differences.
    let full_chars: Vec<(usize, char)> = full.char_indices().collect();
    let spoken_non_ws: Vec<char> = spoken.chars().filter(|c| !c.is_whitespace()).collect();
    if spoken_non_ws.is_empty() {
        return Some(full.to_owned());
    }

    let mut matched = 0usize;
    let mut end_byte = 0usize;
    for (idx, &(_byte_pos, ch)) in full_chars.iter().enumerate() {
        if ch.is_whitespace() {
            continue;
        }
        if matched < spoken_non_ws.len() && ch == spoken_non_ws[matched] {
            matched += 1;
            end_byte = full_chars
                .get(idx + 1)
                .map(|(next_b, _)| *next_b)
                .unwrap_or(full.len());
            if matched == spoken_non_ws.len() {
                break;
            }
        } else {
            // Prefix diverged; fall back to searching the last spoken chunk inside `full`.
            if let Some(pos) = full.find(spoken) {
                let tail = full[pos + spoken.len()..].trim();
                return (!tail.is_empty()).then(|| tail.to_owned());
            }
            return Some(full.to_owned());
        }
    }

    if matched == spoken_non_ws.len() {
        let tail = full[end_byte..].trim();
        (!tail.is_empty()).then(|| tail.to_owned())
    } else {
        Some(full.to_owned())
    }
}

/// Split text for compatible HTTP TTS requests by sentence punctuation and a hard cap of
/// `max_codepoints` Unicode scalar values (default `160`), never splitting UTF-8 characters.
pub fn split_tts_sentences(text: &str, max_codepoints: usize) -> Vec<String> {
    let limit = max_codepoints.max(16);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut raw_sentences = Vec::new();
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    let mut start = 0usize;

    for i in 0..chars.len() {
        let (byte_idx, ch) = chars[i];
        let next_char = chars.get(i + 1).map(|(_, c)| *c);
        let prev_char = if i > 0 { Some(chars[i - 1].1) } else { None };
        let is_break = match ch {
            '。' | '！' | '？' | '!' | '?' | '；' | ';' | '\n' => true,
            '.' => {
                let decimal = prev_char.is_some_and(|c| c.is_ascii_digit())
                    && next_char.is_some_and(|c| c.is_ascii_digit());
                !decimal && next_char.is_none_or(char::is_whitespace)
            }
            _ => false,
        };
        if is_break {
            let end = byte_idx + ch.len_utf8();
            let piece = trimmed[start..end].trim();
            if !piece.is_empty() {
                raw_sentences.push(piece.to_owned());
            }
            start = end;
        }
    }
    if start < trimmed.len() {
        let tail = trimmed[start..].trim();
        if !tail.is_empty() {
            raw_sentences.push(tail.to_owned());
        }
    }

    // Enforce max_codepoints on every sentence without breaking Unicode scalar values.
    let mut out = Vec::new();
    for sentence in raw_sentences {
        if sentence.chars().count() <= limit {
            out.push(sentence);
            continue;
        }
        let mut remaining = sentence.as_str();
        while !remaining.is_empty() {
            let count = remaining.chars().count();
            if count <= limit {
                let s = remaining.trim();
                if !s.is_empty() {
                    out.push(s.to_owned());
                }
                break;
            }
            // Find the byte boundary of the `limit`-th char.
            let mut cut_byte = remaining
                .char_indices()
                .nth(limit)
                .map(|(b, _)| b)
                .unwrap_or(remaining.len());

            // Prefer splitting at the last comma/space within the second half of the window.
            let window = &remaining[..cut_byte];
            if let Some((best_pos, best_ch)) = window
                .char_indices()
                .rev()
                .find(|(_, c)| matches!(c, '，' | ',' | '、' | ' ' | '：' | ':'))
            {
                let prefix_chars = window[..best_pos].chars().count();
                if prefix_chars >= limit / 3 {
                    cut_byte = best_pos + best_ch.len_utf8();
                }
            }

            let part = remaining[..cut_byte].trim();
            if !part.is_empty() {
                out.push(part.to_owned());
            }
            remaining = remaining[cut_byte..].trim_start();
        }
    }
    out
}

/// Condense background task output into a clean spoken summary bounded to `max_chars` (default `400`).
pub fn summarize_for_speech(text: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let stripped = trimmed
            .trim_start_matches(['#', '-', '*', '>'])
            .replace(['`', '*'], "");
        let s = stripped.trim();
        if !s.is_empty() {
            if !cleaned.is_empty() {
                cleaned.push(' ');
            }
            cleaned.push_str(s);
        }
    }
    let normalized = collapse_spaces(&cleaned);
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = normalized.chars().take(keep).collect();
    out.push('…');
    out
}
