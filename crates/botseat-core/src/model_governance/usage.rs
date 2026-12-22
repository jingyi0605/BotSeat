//! Personal 4-dimensional token usage taxonomy, mutually-exclusive task classifier
//! (`routine > cloud_computer > chat > other`), and conservation verifier (`FP-066`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Mutually exclusive task categories in fixed display order.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UsageTaskType {
    Routine,
    CloudComputer,
    Chat,
    Other,
}

impl UsageTaskType {
    pub const FIXED_ORDER: [UsageTaskType; 4] =
        [Self::Routine, Self::CloudComputer, Self::Chat, Self::Other];

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Routine => "routine",
            Self::CloudComputer => "cloud_computer",
            Self::Chat => "chat",
            Self::Other => "other",
        }
    }

    pub fn parse_opt(raw: &str) -> Option<Self> {
        match raw.trim() {
            "routine" => Some(Self::Routine),
            "cloud_computer" => Some(Self::CloudComputer),
            "chat" => Some(Self::Chat),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Inputs for deterministic mutually-exclusive usage task classification.
#[derive(Debug, Clone, Default)]
pub struct UsageClassificationInput<'a> {
    pub capability: &'a str,
    pub run_origin: Option<&'a str>,
    pub has_routine_origin: bool,
    pub used_cloud_computer_tool: bool,
    pub has_chat_channel_or_bot: bool,
}

/// Classify a model usage event into a mutually exclusive task category.
///
/// Strict precedence (`FP-066`):
/// `routine` > `cloud_computer` > `chat` > `other`.
pub fn classify_usage_task_type(input: &UsageClassificationInput<'_>) -> UsageTaskType {
    let cap = input.capability.trim().to_ascii_lowercase();
    let origin = input
        .run_origin
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    if input.has_routine_origin
        || cap == "automation"
        || origin == "routine"
        || origin == "automation"
        || origin == "scheduled"
    {
        return UsageTaskType::Routine;
    }

    if input.used_cloud_computer_tool
        || origin == "cloud_computer"
        || origin == "computer"
        || cap == "acp"
    {
        return UsageTaskType::CloudComputer;
    }

    if matches!(
        cap.as_str(),
        "background" | "compression" | "planning" | "review" | "template_import" | "plugin" | "cli"
    ) || matches!(
        origin.as_str(),
        "background" | "compression" | "memory_curation" | "summary" | "triage" | "system"
    ) {
        return UsageTaskType::Other;
    }

    if input.has_chat_channel_or_bot
        || matches!(
            cap.as_str(),
            "chat"
                | "image_gen"
                | "image_edit"
                | "transcription"
                | "realtime_stt"
                | "realtime_tts"
                | "voice_narration"
        )
        || matches!(
            origin.as_str(),
            "chat" | "channel" | "dm" | "group" | "voice"
        )
    {
        return UsageTaskType::Chat;
    }

    UsageTaskType::Other
}

/// Supported period windows for personal token usage details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsagePeriod {
    Today,
    #[serde(rename = "7d")]
    Last7Days,
    #[serde(rename = "30d")]
    Last30Days,
    CurrentMonth,
    All,
}

impl UsagePeriod {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Last7Days => "7d",
            Self::Last30Days => "30d",
            Self::CurrentMonth => "current_month",
            Self::All => "all",
        }
    }

    pub const fn bucket_granularity(&self) -> &'static str {
        match self {
            Self::Today => "hour",
            Self::Last7Days | Self::Last30Days | Self::CurrentMonth => "day",
            Self::All => "month",
        }
    }

    pub fn parse(raw: Option<&str>) -> Result<Self, CoreError> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("30d") => Ok(Self::Last30Days),
            Some("today") => Ok(Self::Today),
            Some("7d") => Ok(Self::Last7Days),
            Some("current_month") => Ok(Self::CurrentMonth),
            Some("all") => Ok(Self::All),
            Some(other) => Err(CoreError::validation(
                "invalid_usage_period",
                format!(
                    "Unsupported usage period '{other}'; expected today, 7d, 30d, current_month, or all"
                ),
            )),
        }
    }
}

/// Validate `tzOffsetMinutes` in `[-840, 840]` (UTC-14:00 to UTC+14:00).
pub fn validate_tz_offset_minutes(offset: i32) -> Result<i32, CoreError> {
    if !(-840..=840).contains(&offset) {
        return Err(CoreError::validation(
            "invalid_usage_timezone",
            "tzOffsetMinutes must be an integer between -840 and 840",
        ));
    }
    Ok(offset)
}

/// 4-state personal usage summary status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PersonalUsageSummaryStatus {
    Empty,
    Ready,
    Partial,
    Unknown,
}

impl PersonalUsageSummaryStatus {
    pub fn from_counts(
        invocation_count: i64,
        known_invocation_count: i64,
        unknown_invocation_count: i64,
    ) -> Self {
        if invocation_count == 0 {
            Self::Empty
        } else if known_invocation_count == 0 {
            Self::Unknown
        } else if unknown_invocation_count > 0 {
            Self::Partial
        } else {
            Self::Ready
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalUsageSummary {
    pub status: PersonalUsageSummaryStatus,
    pub invocation_count: i64,
    pub known_invocation_count: i64,
    pub unknown_invocation_count: i64,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalUsagePeriodBucket {
    pub bucket: String,
    pub invocation_count: i64,
    pub known_invocation_count: i64,
    pub unknown_invocation_count: i64,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalUsageModelRow {
    pub provider_id: String,
    pub model_id: String,
    pub invocation_count: i64,
    pub known_invocation_count: i64,
    pub unknown_invocation_count: i64,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalUsageBotRow {
    pub bot_id: String,
    pub bot_name: String,
    pub deleted: bool,
    pub invocation_count: i64,
    pub known_invocation_count: i64,
    pub unknown_invocation_count: i64,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalUsageTaskTypeRow {
    pub task_type: UsageTaskType,
    pub invocation_count: i64,
    pub known_invocation_count: i64,
    pub unknown_invocation_count: i64,
    pub total_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalTokenUsageDetailsView {
    pub space_mode: String,
    pub period: UsagePeriod,
    pub granularity: String,
    pub tz_offset_minutes: i32,
    pub summary: PersonalUsageSummary,
    pub by_period: Vec<PersonalUsagePeriodBucket>,
    pub by_model: Vec<PersonalUsageModelRow>,
    pub by_bot: Vec<PersonalUsageBotRow>,
    pub by_task_type: Vec<PersonalUsageTaskTypeRow>,
}

/// Verify Property 6: 4-dimensional conservation across `byPeriod`, `byModel`, `byBot`, `byTaskType`.
pub fn verify_four_dimension_conservation(view: &PersonalTokenUsageDetailsView) -> bool {
    let expected_inv = view.summary.invocation_count;
    let sum_p_inv: i64 = view.by_period.iter().map(|b| b.invocation_count).sum();
    let sum_m_inv: i64 = view.by_model.iter().map(|b| b.invocation_count).sum();
    let sum_b_inv: i64 = view.by_bot.iter().map(|b| b.invocation_count).sum();
    let sum_t_inv: i64 = view.by_task_type.iter().map(|b| b.invocation_count).sum();
    if sum_p_inv != expected_inv
        || sum_m_inv != expected_inv
        || sum_b_inv != expected_inv
        || sum_t_inv != expected_inv
    {
        return false;
    }

    match view.summary.status {
        PersonalUsageSummaryStatus::Unknown => view.summary.total_tokens.is_none(),
        PersonalUsageSummaryStatus::Empty => expected_inv == 0,
        PersonalUsageSummaryStatus::Ready | PersonalUsageSummaryStatus::Partial => {
            let Some(expected_tok) = view.summary.total_tokens else {
                return false;
            };
            let sum_p_tok: i64 = view.by_period.iter().filter_map(|b| b.total_tokens).sum();
            let sum_m_tok: i64 = view.by_model.iter().filter_map(|b| b.total_tokens).sum();
            let sum_b_tok: i64 = view.by_bot.iter().filter_map(|b| b.total_tokens).sum();
            let sum_t_tok: i64 = view
                .by_task_type
                .iter()
                .filter_map(|b| b.total_tokens)
                .sum();
            sum_p_tok == expected_tok
                && sum_m_tok == expected_tok
                && sum_b_tok == expected_tok
                && sum_t_tok == expected_tok
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_type_precedence_is_strictly_routine_cloud_chat_other() {
        // Routine wins even when cloud_computer and chat are true
        assert_eq!(
            classify_usage_task_type(&UsageClassificationInput {
                capability: "chat",
                run_origin: Some("chat"),
                has_routine_origin: true,
                used_cloud_computer_tool: true,
                has_chat_channel_or_bot: true,
            }),
            UsageTaskType::Routine
        );

        // CloudComputer wins over chat
        assert_eq!(
            classify_usage_task_type(&UsageClassificationInput {
                capability: "chat",
                run_origin: Some("chat"),
                has_routine_origin: false,
                used_cloud_computer_tool: true,
                has_chat_channel_or_bot: true,
            }),
            UsageTaskType::CloudComputer
        );

        // Chat wins over default other
        assert_eq!(
            classify_usage_task_type(&UsageClassificationInput {
                capability: "chat",
                run_origin: Some("dm"),
                has_routine_origin: false,
                used_cloud_computer_tool: false,
                has_chat_channel_or_bot: true,
            }),
            UsageTaskType::Chat
        );

        // Background auxiliary inference -> Other
        assert_eq!(
            classify_usage_task_type(&UsageClassificationInput {
                capability: "background",
                run_origin: Some("summary"),
                has_routine_origin: false,
                used_cloud_computer_tool: false,
                has_chat_channel_or_bot: true,
            }),
            UsageTaskType::Other
        );
    }

    #[test]
    fn validates_usage_periods_and_timezone_bounds() {
        assert_eq!(UsagePeriod::parse(None).unwrap(), UsagePeriod::Last30Days);
        assert_eq!(
            UsagePeriod::parse(Some("today")).unwrap(),
            UsagePeriod::Today
        );
        assert_eq!(
            UsagePeriod::parse(Some("7d")).unwrap(),
            UsagePeriod::Last7Days
        );
        assert_eq!(
            UsagePeriod::parse(Some("current_month")).unwrap(),
            UsagePeriod::CurrentMonth
        );
        assert_eq!(UsagePeriod::parse(Some("all")).unwrap(), UsagePeriod::All);
        assert!(UsagePeriod::parse(Some("90d")).is_err());

        assert_eq!(validate_tz_offset_minutes(-840).unwrap(), -840);
        assert_eq!(validate_tz_offset_minutes(480).unwrap(), 480);
        assert!(validate_tz_offset_minutes(841).is_err());
        assert!(validate_tz_offset_minutes(-841).is_err());
    }
}
