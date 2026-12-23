//! Proactive bot introductions: a freshly created bot greets its owner first instead of waiting
//! for the user, and a bot created by another bot (`CreateAgent`) acknowledges the creator's
//! private briefing before greeting the owner.
//!
//! Queue payloads (`JobQueueName::BotWake`):
//! - `{"kind": "bot_greeting", "botId", "channelId", "creatorName"?, "briefing"?}` runs one turn
//!   in the bot's home DM that opens the conversation.
//! - `{"kind": "bot_a2a_reply", "botId", "channelId", "replyToBotId", "creatorName", "briefing",
//!   "greetChannelId"}` runs one tool-less turn in the agent DM that answers the creator, then
//!   enqueues the matching `bot_greeting` job.

use botseat_core::enums::JobQueueName;
use botseat_core::models::EnqueueJob;
use serde_json::{Value, json};
use uuid::Uuid;

pub const KIND_BOT_GREETING: &str = "bot_greeting";
pub const KIND_BOT_A2A_REPLY: &str = "bot_a2a_reply";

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
}
