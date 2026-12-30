//! Multi-bot group relay routing (`@mention` parsing, member caps) and `bot_run_leases` scope keys (`FP-033`).

use uuid::Uuid;

use crate::enums::{ChannelKind, GroupMode};
use crate::error::CoreError;
use crate::group::coordination::MAX_COORDINATED_MEMBERS;

pub const MAX_RELAY_MEMBERS: usize = 6;

/// Typed lease scope for `bot_run_leases(bot_id, scope)`.
/// Same `(bot_id, scope)` is strictly mutually exclusive; distinct scopes run legally in parallel.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BotLeaseScope {
    Foreground,
    SideChat(Uuid),
    Subagent(Uuid),
    Outcome(Uuid),
    OutcomeThread(Uuid),
    Automation(Uuid),
}

impl BotLeaseScope {
    pub fn as_scope_key(&self) -> String {
        match self {
            Self::Foreground => "foreground".to_owned(),
            Self::SideChat(id) => format!("side-chat:{id}"),
            Self::Subagent(id) => format!("subagent:{id}"),
            Self::Outcome(id) => format!("outcome:{id}"),
            Self::OutcomeThread(id) => format!("outcome-thread:{id}"),
            Self::Automation(id) => format!("automation:{id}"),
        }
    }

    /// Resolve the session-level foreground lease scope for a channel.
    /// Primary DM (`bot_dm`) preserves the canonical `"foreground"` lease key;
    /// temporary sessions (`bot_side_chat`) use an independent `"side-chat:{channel_id}"` scope.
    pub fn for_channel(kind: ChannelKind, channel_id: Uuid) -> Self {
        match kind {
            ChannelKind::BotSideChat => Self::SideChat(channel_id),
            _ => Self::Foreground,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMemberDescriptor {
    pub bot_id: Uuid,
    pub name: String,
    pub ordinal: i32,
}

/// Enforce member limits (`relay <= 6`, `coordinated <= 24`).
pub fn validate_group_member_count(mode: GroupMode, count: usize) -> Result<(), CoreError> {
    if count == 0 {
        return Err(CoreError::validation(
            "invalid_request",
            "Group must contain at least 1 bot member",
        ));
    }
    let limit = match mode {
        GroupMode::Relay => MAX_RELAY_MEMBERS,
        GroupMode::Coordinated => MAX_COORDINATED_MEMBERS,
    };
    if count > limit {
        return Err(CoreError::validation(
            "group_member_limit_exceeded",
            format!(
                "Group mode '{}' allows at most {limit} members (got {count})",
                mode.as_str()
            ),
        ));
    }
    Ok(())
}

/// Check whether `content` contains `@all` (or `@所有人`).
pub fn mentions_all(content: &str) -> bool {
    let lower = content.to_lowercase();
    lower.contains("@all") || content.contains("@所有人")
}

/// Extract ordered mentioned bot IDs from message text matching `@<name>` or `@<uuid>`.
pub fn extract_mentioned_bot_ids(content: &str, members: &[GroupMemberDescriptor]) -> Vec<Uuid> {
    let lower = content.to_lowercase();
    let mut matched = Vec::new();
    for m in members {
        let by_name = format!("@{}", m.name.trim().to_lowercase());
        let by_id = format!("@{}", m.bot_id);
        if (!m.name.trim().is_empty() && lower.contains(&by_name)) || lower.contains(&by_id) {
            matched.push(m.bot_id);
        }
    }
    matched
}

/// Resolve ordered responder bot IDs for a `relay` group message.
pub fn resolve_relay_responder_ids(content: &str, members: &[GroupMemberDescriptor]) -> Vec<Uuid> {
    let mut ordered = members.to_vec();
    ordered.sort_by_key(|m| (m.ordinal, m.bot_id));
    if mentions_all(content) {
        return ordered.into_iter().map(|m| m.bot_id).collect();
    }
    let mentioned = extract_mentioned_bot_ids(content, &ordered);
    if !mentioned.is_empty() {
        return mentioned;
    }
    ordered.into_iter().map(|m| m.bot_id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relay_mentions_and_enforces_member_limits() {
        let id1 = Uuid::now_v7();
        let id2 = Uuid::now_v7();
        let members = vec![
            GroupMemberDescriptor {
                bot_id: id1,
                name: "Alice".to_owned(),
                ordinal: 0,
            },
            GroupMemberDescriptor {
                bot_id: id2,
                name: "Bob".to_owned(),
                ordinal: 1,
            },
        ];

        assert_eq!(
            resolve_relay_responder_ids("Hello team", &members),
            vec![id1, id2]
        );
        assert_eq!(
            resolve_relay_responder_ids("Hey @Bob please check", &members),
            vec![id2]
        );
        assert_eq!(
            resolve_relay_responder_ids("@all status?", &members),
            vec![id1, id2]
        );

        assert!(validate_group_member_count(GroupMode::Relay, 6).is_ok());
        assert!(validate_group_member_count(GroupMode::Relay, 7).is_err());
        assert!(validate_group_member_count(GroupMode::Coordinated, 24).is_ok());
        assert!(validate_group_member_count(GroupMode::Coordinated, 25).is_err());

        assert_eq!(BotLeaseScope::Foreground.as_scope_key(), "foreground");
        assert_eq!(
            BotLeaseScope::SideChat(id1).as_scope_key(),
            format!("side-chat:{id1}")
        );
        assert_eq!(
            BotLeaseScope::Subagent(id2).as_scope_key(),
            format!("subagent:{id2}")
        );
        assert_eq!(
            BotLeaseScope::for_channel(ChannelKind::BotDm, id1),
            BotLeaseScope::Foreground
        );
        assert_eq!(
            BotLeaseScope::for_channel(ChannelKind::BotSideChat, id1),
            BotLeaseScope::SideChat(id1)
        );
        assert!(
            BotLeaseScope::Outcome(id1)
                .as_scope_key()
                .starts_with("outcome:")
        );
    }
}
