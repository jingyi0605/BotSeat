//! Deterministic robot avatar look generator mirroring `apps/desktop/src/components/brand/robotLooks.ts`.
//!
//! Ensures every newly created Bot (whether via `CreateAgent` tool, HTTP API, or onboarding UI)
//! receives a canonical `robot-v1-<motif>-<shell><eyes><smile><cheeks>` icon and matching palette
//! color automatically when no valid custom robot icon is provided.

const MOTIFS: &[&str] = &[
    "orbit",
    "cat",
    "bunny",
    "bear",
    "sprout",
    "crown",
    "star",
    "twin",
    "headphones",
    "wings",
    "bolt",
    "propeller",
    "flower",
    "horns",
    "fin",
    "pixel",
];

const COLORS: &[&str] = &[
    "indigo", "amber", "orchid", "teal", "slate", "graphite", "pearl", "coral", "mint", "sky",
    "lilac", "citrus", "rose", "copper", "lagoon", "gold",
];

fn contains_ascii_word(lower: &str, word: &str) -> bool {
    let bytes = lower.as_bytes();
    let wbytes = word.as_bytes();
    if wbytes.is_empty() || bytes.len() < wbytes.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = lower[start..].find(word) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric() && bytes[abs - 1] != b'_';
        let right_idx = abs + wbytes.len();
        let right_ok = right_idx == bytes.len()
            || !bytes[right_idx].is_ascii_alphanumeric() && bytes[right_idx] != b'_';
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn find_motif_hint(normalized: &str) -> Option<usize> {
    let lower = normalized.to_ascii_lowercase();
    let checks: [(usize, bool); 16] = [
        (
            0,
            contains_any(&lower, &["轨道", "卫星", "宇宙", "orbit", "cosmo", "atlas"]),
        ),
        (
            1,
            contains_any(&lower, &["猫", "喵", "狸", "kitty", "neko"])
                || contains_ascii_word(&lower, "cat"),
        ),
        (2, contains_any(&lower, &["兔", "bunny", "rabbit"])),
        (3, contains_any(&lower, &["熊", "墨白", "panda", "bear"])),
        (
            4,
            contains_any(
                &lower,
                &[
                    "芽", "叶", "禾", "竹", "草", "树", "sprout", "leaf", "juniper",
                ],
            ),
        ),
        (
            5,
            contains_any(
                &lower,
                &["王", "皇", "冠", "公主", "king", "queen", "crown", "royal"],
            ),
        ),
        (
            6,
            contains_any(&lower, &["星", "辰", "nova", "star", "orion"]),
        ),
        (
            7,
            contains_any(&lower, &["信号", "雷达", "雷霆", "radar", "signal"]),
        ),
        (
            8,
            contains_any(
                &lower,
                &["音", "歌", "乐队", "回声", "echo", "beat", "music"],
            ),
        ),
        (
            9,
            contains_any(&lower, &["羽", "翼", "风", "岚", "wing", "sky", "breeze"]),
        ),
        (
            10,
            contains_any(&lower, &["电", "闪", "光速", "bolt", "flash", "volt"]),
        ),
        (
            11,
            contains_any(&lower, &["飞", "旋", "航", "pilot", "aero"]),
        ),
        (
            12,
            contains_any(&lower, &["花", "樱", "桃", "莲", "rose", "bloom", "daisy"]),
        ),
        (
            13,
            contains_any(&lower, &["龙", "角", "牛", "dragon", "dino"]),
        ),
        (
            14,
            contains_any(
                &lower,
                &["鱼", "鲸", "海", "浪", "鲨", "finley", "ocean", "whale"],
            ),
        ),
        (
            15,
            contains_any(&lower, &["像素", "方块", "积木", "pixel", "cube"]),
        ),
    ];
    checks
        .into_iter()
        .find(|(_, matched)| *matched)
        .map(|(idx, _)| idx)
}

fn name_seed(name: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for ch in name.chars() {
        hash = (hash ^ (ch as u32)).wrapping_mul(16_777_619);
    }
    hash = (hash ^ (hash >> 16)).wrapping_mul(0x045d_9f3b);
    hash ^ (hash >> 16)
}

/// Returns `true` when `icon` is a valid `robot-v1-<motif>-<shell><eyes><smile><cheeks>` descriptor.
pub fn is_valid_robot_icon(icon: &str) -> bool {
    let Some(rest) = icon.strip_prefix("robot-v1-") else {
        return false;
    };
    let Some((motif, digits)) = rest.rsplit_once('-') else {
        return false;
    };
    if !MOTIFS.contains(&motif) {
        return false;
    }
    let bytes = digits.as_bytes();
    if bytes.len() != 4 {
        return false;
    }
    (b'0'..=b'3').contains(&bytes[0])
        && (b'0'..=b'7').contains(&bytes[1])
        && (b'0'..=b'3').contains(&bytes[2])
        && (b'0'..=b'3').contains(&bytes[3])
}

/// Returns `true` when `color` is one of the 16 canonical robot palette color names.
pub fn is_valid_robot_color(color: &str) -> bool {
    COLORS.contains(&color)
}

/// Generate the canonical default `(icon, color)` pair for a bot name (`variant = 0`),
/// matching `apps/desktop/src/components/brand/robotLooks.ts::robotLook(name, 0)`.
pub fn default_robot_look(name: &str) -> (String, String) {
    let normalized = name.trim();
    let seed = name_seed(normalized);
    let hint = find_motif_hint(normalized);
    let motif_idx = hint.unwrap_or((seed as usize) % MOTIFS.len());
    let motif = MOTIFS[motif_idx];
    let base_color = if motif == "bear" && hint.is_some() {
        // "pearl" index in COLORS
        6usize
    } else {
        (seed >> 8) as usize
    };
    let color = COLORS[base_color % COLORS.len()];
    let shell = (seed >> 16) % 4;
    let eyes = (seed >> 20) % 8;
    let smile = (seed >> 24) % 4;
    let cheeks = (seed >> 28) % 4;
    (
        format!("robot-v1-{motif}-{shell}{eyes}{smile}{cheeks}"),
        color.to_owned(),
    )
}

/// Derive the cache-busted custom uploaded avatar URL from `bots.preferences`, if present.
pub fn bot_avatar_url_from_preferences(
    bot_id: uuid::Uuid,
    preferences: &serde_json::Value,
) -> Option<String> {
    let sha = preferences
        .get("avatarAssetSha256")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let ver: String = sha.chars().take(12).collect();
    Some(format!("/api/v0/bots/{bot_id}/avatar?v={ver}"))
}

/// Resolve a bot's `(icon, color)` for agent-initiated creation (`CreateAgent`): preserves valid
/// `robot-v1-*` icons and known palette colors, automatically filling in deterministic
/// `default_robot_look(name)` whenever the caller omitted them or supplied non-standard values.
pub fn resolve_bot_look(
    name: &str,
    icon: Option<String>,
    color: Option<String>,
) -> (String, String) {
    let (default_icon, default_color) = default_robot_look(name);
    let final_icon = icon
        .map(|s| s.trim().to_owned())
        .filter(|s| is_valid_robot_icon(s))
        .unwrap_or(default_icon);
    let final_color = color
        .map(|s| s.trim().to_owned())
        .filter(|s| is_valid_robot_color(s))
        .unwrap_or(default_color);
    (final_icon, final_color)
}

/// Resolve a bot's `(icon, color)` for explicit owner creation (`POST /api/v0/bots`):
/// any non-empty `icon` or `color` manually specified by the owner is preserved with highest
/// priority; automatic `default_robot_look(name)` is only applied when omitted/blank.
pub fn resolve_owner_bot_look(
    name: &str,
    icon: Option<String>,
    color: Option<String>,
) -> (String, String) {
    let (default_icon, default_color) = default_robot_look(name);
    let final_icon = icon
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_icon);
    let final_color = color
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_color);
    (final_icon, final_color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_frontend_motif_hints_and_validates_encoding() {
        let (bear_icon, bear_color) = default_robot_look("墨白");
        assert!(bear_icon.starts_with("robot-v1-bear-"));
        assert_eq!(bear_color, "pearl");
        assert!(is_valid_robot_icon(&bear_icon));

        let (sprout_icon, _) = default_robot_look("青禾");
        assert!(sprout_icon.starts_with("robot-v1-sprout-"));
        assert!(is_valid_robot_icon(&sprout_icon));

        let (bunny_icon, _) = default_robot_look("雪兔");
        assert!(bunny_icon.starts_with("robot-v1-bunny-"));

        let (wings_icon, _) = default_robot_look("寻风");
        assert!(wings_icon.starts_with("robot-v1-wings-"));

        let (star_icon, _) = default_robot_look("Nova");
        assert!(star_icon.starts_with("robot-v1-star-"));

        // Preserves explicit valid robot look and replaces invalid/empty placeholders
        let (resolved_icon, resolved_color) =
            resolve_bot_look("青禾", Some("🤖".to_owned()), Some("#123456".to_owned()));
        assert_eq!(resolved_icon, sprout_icon);
        assert!(is_valid_robot_color(&resolved_color));

        let (kept_icon, kept_color) = resolve_bot_look(
            "青禾",
            Some("robot-v1-cat-1230".to_owned()),
            Some("coral".to_owned()),
        );
        assert_eq!(kept_icon, "robot-v1-cat-1230");
        assert_eq!(kept_color, "coral");

        // Owner-specified icon/color ALWAYS takes priority and is never overwritten
        let (owner_icon, owner_color) =
            resolve_owner_bot_look("青禾", Some("🦊".to_owned()), Some("#ff5500".to_owned()));
        assert_eq!(owner_icon, "🦊");
        assert_eq!(owner_color, "#ff5500");

        let (owner_auto_icon, _) = resolve_owner_bot_look("青禾", None, None);
        assert_eq!(owner_auto_icon, sprout_icon);

        let bid = uuid::Uuid::nil();
        assert_eq!(
            bot_avatar_url_from_preferences(
                bid,
                &serde_json::json!({ "avatarAssetSha256": "abcdef1234567890" })
            )
            .as_deref(),
            Some("/api/v0/bots/00000000-0000-0000-0000-000000000000/avatar?v=abcdef123456")
        );
        assert!(bot_avatar_url_from_preferences(bid, &serde_json::json!({})).is_none());
    }
}
