//! Proactive bot introductions:
//! - A freshly created bot greets its owner first instead of waiting for the user, and a bot
//!   created by another bot (`CreateAgent`) acknowledges the creator's private briefing before
//!   greeting the owner.
//! - A freshly created group runs a sequential kickoff (`group_kickoff`): the group owner bot
//!   first announces the group's purpose and roster, then each remaining member reads the group
//!   context (the owner's announcement and prior introductions) and speaks once in order.
//!
//! Queue payloads (`JobQueueName::BotWake`):
//! - `{"kind": "bot_greeting", "botId", "channelId", "creatorName"?, "briefing"?}` runs one turn
//!   in the bot's home DM that opens the conversation.
//! - `{"kind": "bot_a2a_reply", "botId", "channelId", "replyToBotId", "creatorName", "briefing",
//!   "greetChannelId"}` runs one tool-less turn in the agent DM that answers the creator, then
//!   enqueues the matching `bot_greeting` job.
//! - `{"kind": "group_kickoff", "channelId", "stage": "owner_announce"|"member_intro",
//!   "stepIndex", "botId", "ownerBotId", "ownerName", "remainingBotIds": [...], "groupName",
//!   "groupDescription"?, "creatorName"?}` runs one tool-less turn in the new group, then chains
//!   the next member in `remainingBotIds` until every member has spoken once.

use botseat_core::enums::JobQueueName;
use botseat_core::models::EnqueueJob;
use serde_json::{Value, json};
use uuid::Uuid;

pub const KIND_BOT_GREETING: &str = "bot_greeting";
pub const KIND_BOT_A2A_REPLY: &str = "bot_a2a_reply";
pub const KIND_GROUP_KICKOFF: &str = "group_kickoff";
pub const GROUP_KICKOFF_STAGE_OWNER: &str = "owner_announce";
pub const GROUP_KICKOFF_STAGE_MEMBER: &str = "member_intro";

/// Lightweight member snapshot included in group kickoff prompts so bots know who else is in the group.
#[derive(Debug, Clone)]
pub struct GroupMemberProfile {
    pub bot_id: Uuid,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
}

fn payload_str<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// System hint for the opening turn in the bot's home DM.
pub fn greeting_turn_hint(payload: &Value) -> String {
    let mut hint = String::from(
        "You were just created and this direct chat with your owner is still empty. \
         Start the conversation yourself now: greet your owner warmly, introduce who you are and \
         what you can help with based on your instructions and profile, then end with one short, \
         concrete question that invites them to hand you a first task. Keep it to 2-4 short \
         sentences, sound natural rather than like a feature list, and do not call any tools. \
         Write in the language of your instructions and profile; if unclear, use Simplified Chinese.",
    );
    if let Some(creator) = payload_str(payload, "creatorName") {
        hint.push_str(&format!(
            "\n\nYou were created by your colleague bot \"{creator}\" at your owner's request. \
             You may briefly mention that {creator} set you up."
        ));
    }
    if let Some(briefing) = payload_str(payload, "briefing") {
        hint.push_str(&format!(
            "\n\nBriefing you received from your creator about your role and your owner's \
             preferences:\n{briefing}"
        ));
    }
    hint
}

/// Synthetic user prompt for the greeting turn (the home DM has no user message yet).
pub const GREETING_TURN_PROMPT: &str =
    "[System event] Your owner just opened a chat with you for the first time. Say hello first.";

/// System hint for the tool-less acknowledgement turn in the agent DM.
pub fn a2a_reply_turn_hint(payload: &Value) -> String {
    let creator = payload_str(payload, "creatorName").unwrap_or("your creator");
    format!(
        "You were just created by your colleague bot \"{creator}\", who has privately briefed \
         you on your role and on your owner's preferences. Reply to {creator} directly: confirm in \
         1-3 short sentences what you understood about your role and how you will work with your \
         owner, and mention that you will now say hello to your owner. Do not call any tools. \
         Use the same language as the briefing."
    )
}

/// Builds the follow-up greeting job enqueued after an A2A acknowledgement turn.
pub fn greeting_job_after_a2a(bot_id: Uuid, payload: &Value) -> Option<EnqueueJob> {
    let greet_channel = payload_str(payload, "greetChannelId")?;
    let mut job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": KIND_BOT_GREETING,
            "botId": bot_id,
            "channelId": greet_channel,
            "creatorName": payload.get("creatorName"),
            "briefing": payload.get("briefing"),
        }),
    );
    job.dedupe_key = Some(format!("bot-greeting:{bot_id}"));
    Some(job)
}

fn format_member_roster(
    members: &[GroupMemberProfile],
    owner_bot_id: Option<Uuid>,
    current_bot_id: Uuid,
) -> String {
    let mut lines = Vec::with_capacity(members.len());
    for m in members {
        let mut tags = Vec::new();
        if owner_bot_id == Some(m.bot_id) {
            tags.push("group owner");
        }
        if m.bot_id == current_bot_id {
            tags.push("you");
        }
        let role_detail = m
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                m.description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        let mut line = format!("- {}", m.name);
        if !tags.is_empty() {
            line.push_str(&format!(" ({})", tags.join(", ")));
        }
        if let Some(detail) = role_detail {
            line.push_str(&format!(": {detail}"));
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// System hint for a `group_kickoff` turn (either the group owner's opening announcement or a
/// subsequent member's contextual introduction).
pub fn group_kickoff_turn_hint(
    payload: &Value,
    members: &[GroupMemberProfile],
    current_bot_id: Uuid,
) -> String {
    let group_name = payload_str(payload, "groupName").unwrap_or("this group");
    let group_desc = payload_str(payload, "groupDescription");
    let stage = payload_str(payload, "stage").unwrap_or(GROUP_KICKOFF_STAGE_MEMBER);
    let owner_bot_id = payload_str(payload, "ownerBotId").and_then(|s| Uuid::parse_str(s).ok());
    let owner_name = payload_str(payload, "ownerName").unwrap_or("the group owner");
    let creator_name = payload_str(payload, "creatorName");
    let has_other_members = members.iter().any(|m| m.bot_id != current_bot_id);
    let roster = format_member_roster(members, owner_bot_id, current_bot_id);

    let mut hint = if stage == GROUP_KICKOFF_STAGE_OWNER {
        let invite_clause = if has_other_members {
            "Welcome the other members briefly and invite each of them to read the context and introduce themselves once."
        } else {
            "Briefly welcome your owner and invite them to start the first topic or task."
        };
        format!(
            "Group chat \"{group_name}\" was just created and is still empty. You are the group \
             owner (群主) for this group kickoff. Open the group chat yourself now: clearly \
             announce the group's purpose and how members will collaborate here. {invite_clause} \
             Keep it to 2-5 short, natural sentences, do not call any tools, and write in the \
             language of the group name/description and your profile (default Simplified Chinese)."
        )
    } else {
        format!(
            "Group chat \"{group_name}\" was just created and led by group owner \"{owner_name}\". \
             This is your one-time group kickoff introduction. First read the group owner's \
             opening announcement and any earlier members' messages in the conversation history so \
             you fully understand the group's purpose and context, then speak once: acknowledge \
             the group's purpose and briefly introduce your specialty and how you will contribute \
             alongside the other members. Keep it to 2-3 short, natural sentences, avoid repeating \
             what others already said, do not call any tools, and match the language of the group \
             announcement (default Simplified Chinese)."
        )
    };

    if let Some(desc) = group_desc {
        hint.push_str(&format!("\n\nGroup purpose / description:\n{desc}"));
    }
    if stage == GROUP_KICKOFF_STAGE_OWNER
        && let Some(creator) = creator_name
        && creator != owner_name
    {
        hint.push_str(&format!(
            "\n\nThis group was set up by \"{creator}\" at your owner's request."
        ));
    }
    if !roster.is_empty() {
        hint.push_str(&format!("\n\nGroup members:\n{roster}"));
    }
    hint
}

/// Synthetic user prompt appended for a `group_kickoff` turn.
pub fn group_kickoff_turn_prompt(payload: &Value) -> String {
    let group_name = payload_str(payload, "groupName").unwrap_or("this group");
    let stage = payload_str(payload, "stage").unwrap_or(GROUP_KICKOFF_STAGE_MEMBER);
    if stage == GROUP_KICKOFF_STAGE_OWNER {
        format!(
            "[System event] Group \"{group_name}\" was just created. As the group owner, announce \
             the group's purpose now."
        )
    } else {
        format!(
            "[System event] Group \"{group_name}\" was just created. Based on the group owner's \
             announcement and prior members' introductions above, speak once to introduce your \
             role in this group."
        )
    }
}

/// Builds the next sequential `group_kickoff` job from `remainingBotIds`, or `None` once every
/// member has had their turn.
pub fn next_group_kickoff_job(payload: &Value) -> Option<EnqueueJob> {
    let channel_id = payload_str(payload, "channelId")?;
    let remaining: Vec<String> = payload
        .get("remainingBotIds")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let (next_bot_id, tail) = remaining.split_first()?;
    let next_step = payload
        .get("stepIndex")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        + 1;

    let mut next_payload = payload.clone();
    if let Some(obj) = next_payload.as_object_mut() {
        obj.insert("kind".to_owned(), json!(KIND_GROUP_KICKOFF));
        obj.insert("stage".to_owned(), json!(GROUP_KICKOFF_STAGE_MEMBER));
        obj.insert("stepIndex".to_owned(), json!(next_step));
        obj.insert("botId".to_owned(), json!(next_bot_id));
        obj.insert("remainingBotIds".to_owned(), json!(tail));
    }

    let mut job = EnqueueJob::new(JobQueueName::BotWake, next_payload);
    job.dedupe_key = Some(format!(
        "group-kickoff:{channel_id}:{next_step}:{next_bot_id}"
    ));
    Some(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeting_hint_includes_creator_and_briefing() {
        let hint = greeting_turn_hint(&json!({
            "creatorName": "寻风",
            "briefing": "主人希望你简洁直接",
        }));
        assert!(hint.contains("寻风"));
        assert!(hint.contains("主人希望你简洁直接"));
        let plain = greeting_turn_hint(&json!({}));
        assert!(!plain.contains("Briefing"));
    }

    #[test]
    fn greeting_job_after_a2a_targets_home_dm() {
        let bot_id = Uuid::nil();
        let dm = Uuid::max();
        let job = greeting_job_after_a2a(
            bot_id,
            &json!({ "greetChannelId": dm.to_string(), "creatorName": "寻风", "briefing": "x" }),
        )
        .expect("job");
        assert_eq!(job.payload["kind"], KIND_BOT_GREETING);
        assert_eq!(job.payload["channelId"], dm.to_string());
        assert_eq!(
            job.dedupe_key.as_deref(),
            Some("bot-greeting:00000000-0000-0000-0000-000000000000")
        );
        assert!(greeting_job_after_a2a(bot_id, &json!({})).is_none());
    }

    #[test]
    fn group_kickoff_hints_and_chaining_cover_owner_and_members() {
        let owner_id = Uuid::from_u128(1);
        let member_a = Uuid::from_u128(2);
        let member_b = Uuid::from_u128(3);
        let members = vec![
            GroupMemberProfile {
                bot_id: owner_id,
                name: "雪兔".into(),
                title: Some("通用助理".into()),
                description: None,
            },
            GroupMemberProfile {
                bot_id: member_a,
                name: "光影".into(),
                title: Some("摄影兴趣伙伴".into()),
                description: None,
            },
            GroupMemberProfile {
                bot_id: member_b,
                name: "小灶".into(),
                title: Some("美食烹饪伙伴".into()),
                description: None,
            },
        ];
        let payload = json!({
            "kind": KIND_GROUP_KICKOFF,
            "channelId": "chan-life",
            "stage": GROUP_KICKOFF_STAGE_OWNER,
            "stepIndex": 0,
            "botId": owner_id.to_string(),
            "ownerBotId": owner_id.to_string(),
            "ownerName": "雪兔",
            "remainingBotIds": [member_a.to_string(), member_b.to_string()],
            "groupName": "生活馆",
            "groupDescription": "兴趣生活群：摄影、美食交流",
        });

        let owner_hint = group_kickoff_turn_hint(&payload, &members, owner_id);
        assert!(owner_hint.contains("group owner"));
        assert!(owner_hint.contains("生活馆"));
        assert!(owner_hint.contains("兴趣生活群：摄影、美食交流"));
        assert!(owner_hint.contains("光影"));
        assert!(owner_hint.contains("小灶"));

        let next1 = next_group_kickoff_job(&payload).expect("first member job");
        assert_eq!(next1.payload["stage"], GROUP_KICKOFF_STAGE_MEMBER);
        assert_eq!(next1.payload["stepIndex"], 1);
        assert_eq!(next1.payload["botId"], member_a.to_string());
        assert_eq!(
            next1.payload["remainingBotIds"],
            json!([member_b.to_string()])
        );
        assert_eq!(
            next1.dedupe_key.as_deref(),
            Some(format!("group-kickoff:chan-life:1:{member_a}").as_str())
        );

        let member_hint = group_kickoff_turn_hint(&next1.payload, &members, member_a);
        assert!(member_hint.contains("one-time group kickoff introduction"));
        assert!(member_hint.contains("雪兔"));
        assert!(member_hint.contains("光影 (you)"));

        let next2 = next_group_kickoff_job(&next1.payload).expect("second member job");
        assert_eq!(next2.payload["stepIndex"], 2);
        assert_eq!(next2.payload["botId"], member_b.to_string());
        assert_eq!(next2.payload["remainingBotIds"], json!([]));
        assert!(next_group_kickoff_job(&next2.payload).is_none());
    }
}
