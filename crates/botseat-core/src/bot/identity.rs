//! Pure policy for Bot identity (`bots.instructions`) writes and revision limits.

use crate::enums::ChannelKind;

pub const MAX_IDENTITY_CHARS: usize = 20_000;
pub const MAX_IDENTITY_REVISIONS: usize = 50;

/// Context for evaluating whether an identity mutation is permitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityWriteInput<'a> {
    pub is_owner_api: bool,
    pub run_origin: Option<&'a str>,
    pub channel_kind: Option<ChannelKind>,
    pub is_subagent: bool,
    pub current_identity: &'a str,
    pub identity: Option<&'a str>,
    pub identity_append: Option<&'a str>,
}

/// Outcome of evaluating an identity write request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityWriteDecision {
    /// Allowed; contains the resolved new identity content and whether it changed.
    Allowed { new_content: String, changed: bool },
    /// Refused cleanly (for bot tools, returns normal tool result `refused: <reason>`).
    Refused(String),
}

/// Evaluate whether `identity` / `identity_append` is allowed under Spec 005 §2.1 & §2.2.
pub fn evaluate_identity_write(input: &IdentityWriteInput<'_>) -> IdentityWriteDecision {
    if input.identity.is_some() && input.identity_append.is_some() {
        return IdentityWriteDecision::Refused(
            "identity and identity_append cannot be provided together".to_owned(),
        );
    }

    if !input.is_owner_api {
        if input.is_subagent {
            return IdentityWriteDecision::Refused(
                "subagents cannot modify bot identity".to_owned(),
            );
        }
        let origin = input.run_origin.unwrap_or_default();
        if origin != "user" || input.channel_kind != Some(ChannelKind::BotDm) {
            return IdentityWriteDecision::Refused(
                "identity can only be updated during a foreground direct message (bot_dm) user turn"
                    .to_owned(),
            );
        }
    }

    let resolved = if let Some(replace) = input.identity {
        let trimmed = replace.trim();
        if !input.is_owner_api && trimmed.is_empty() {
            return IdentityWriteDecision::Refused(
                "bot cannot clear identity to blank; only the owner may clear identity".to_owned(),
            );
        }
        replace.to_owned()
    } else if let Some(append) = input.identity_append {
        let trimmed = append.trim();
        if trimmed.is_empty() {
            return IdentityWriteDecision::Refused("identity_append must not be blank".to_owned());
        }
        if input.current_identity.trim().is_empty() {
            trimmed.to_owned()
        } else {
            format!("{}\n\n{}", input.current_identity.trim_end(), trimmed)
        }
    } else {
        return IdentityWriteDecision::Allowed {
            new_content: input.current_identity.to_owned(),
            changed: false,
        };
    };

    if resolved.chars().count() > MAX_IDENTITY_CHARS {
        return IdentityWriteDecision::Refused(format!(
            "identity exceeds maximum length of {MAX_IDENTITY_CHARS} characters"
        ));
    }

    let changed = resolved != input.current_identity;
    IdentityWriteDecision::Allowed {
        new_content: resolved,
        changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_write_allowed_only_in_foreground_bot_dm() {
        let ok = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: false,
            run_origin: Some("user"),
            channel_kind: Some(ChannelKind::BotDm),
            is_subagent: false,
            current_identity: "Base role",
            identity: None,
            identity_append: Some("Be concise."),
        });
        assert_eq!(
            ok,
            IdentityWriteDecision::Allowed {
                new_content: "Base role\n\nBe concise.".to_owned(),
                changed: true,
            }
        );

        // Group chat refused
        let group_refused = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: false,
            run_origin: Some("user"),
            channel_kind: Some(ChannelKind::Group),
            is_subagent: false,
            current_identity: "Base",
            identity: Some("New"),
            identity_append: None,
        });
        assert!(matches!(group_refused, IdentityWriteDecision::Refused(_)));

        // Routine / subagent refused
        for origin in ["routine", "outcome", "event", "agent", "connector"] {
            let res = evaluate_identity_write(&IdentityWriteInput {
                is_owner_api: false,
                run_origin: Some(origin),
                channel_kind: Some(ChannelKind::BotDm),
                is_subagent: false,
                current_identity: "Base",
                identity: Some("New"),
                identity_append: None,
            });
            assert!(matches!(res, IdentityWriteDecision::Refused(_)));
        }

        // Bot cannot blank identity, owner can
        let bot_blank = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: false,
            run_origin: Some("user"),
            channel_kind: Some(ChannelKind::BotDm),
            is_subagent: false,
            current_identity: "Base",
            identity: Some("   "),
            identity_append: None,
        });
        assert!(matches!(bot_blank, IdentityWriteDecision::Refused(_)));

        let owner_blank = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: true,
            run_origin: None,
            channel_kind: None,
            is_subagent: false,
            current_identity: "Base",
            identity: Some(""),
            identity_append: None,
        });
        assert_eq!(
            owner_blank,
            IdentityWriteDecision::Allowed {
                new_content: String::new(),
                changed: true,
            }
        );
    }

    #[test]
    fn enforces_20000_char_limit_and_mutual_exclusion() {
        let too_long = "a".repeat(MAX_IDENTITY_CHARS + 1);
        let res = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: true,
            run_origin: None,
            channel_kind: None,
            is_subagent: false,
            current_identity: "",
            identity: Some(&too_long),
            identity_append: None,
        });
        assert!(matches!(res, IdentityWriteDecision::Refused(_)));

        let both = evaluate_identity_write(&IdentityWriteInput {
            is_owner_api: false,
            run_origin: Some("user"),
            channel_kind: Some(ChannelKind::BotDm),
            is_subagent: false,
            current_identity: "",
            identity: Some("a"),
            identity_append: Some("b"),
        });
        assert!(matches!(both, IdentityWriteDecision::Refused(_)));
    }
}
