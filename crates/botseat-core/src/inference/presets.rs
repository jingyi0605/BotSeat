//! 7 built-in chat providers and 43 declarative provider presets (`FP-061`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Placeholder API key used exclusively for `openai-*` providers with `noAuth: true`.
pub const BOTSEAT_NO_AUTH_KEY: &str = "botseat-no-auth";

/// Compliant product User-Agent sent on outbound model/provider HTTP requests.
pub const BOTSEAT_CLIENT_USER_AGENT: &str = concat!("BotSeat/", env!("CARGO_PKG_VERSION"));

/// Stable session header expected by OpenCode Console / OpenCode Go for routing & prompt cache reuse.
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

/// Returns `true` when `provider_id` or `base_url` targets OpenCode Console / Zen / Go.
pub fn is_opencode_provider(provider_id: &str, base_url: &str) -> bool {
    let provider_id = provider_template_id(provider_id);
    if provider_id == "opencode" || provider_id.starts_with("opencode-") {
        return true;
    }
    let trimmed = base_url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or("");
    let authority = rest.split('/').next().unwrap_or("");
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "opencode.ai" || host.ends_with(".opencode.ai")
}

/// Resolve the official OpenCode model catalog endpoint when `base_url` uses the
/// Console Inference layout (`/inference/<protocol>/...` or `/inference/go/<protocol>/...`).
pub fn resolve_opencode_models_url(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim_end_matches('/');
    for suffix in [
        "/inference/go/openai/v1",
        "/inference/go/openai",
        "/inference/go/anthropic/v1",
        "/inference/go/anthropic",
        "/inference/go/google/v1beta",
        "/inference/go/google",
        "/inference/go",
    ] {
        if let Some(prefix) = trimmed.strip_suffix(suffix) {
            return Some(format!("{prefix}/inference/go/v1/models"));
        }
    }
    for suffix in [
        "/inference/openai/v1",
        "/inference/openai",
        "/inference/anthropic/v1",
        "/inference/anthropic",
        "/inference/google/v1beta",
        "/inference/google",
        "/inference",
    ] {
        if let Some(prefix) = trimmed.strip_suffix(suffix) {
            return Some(format!("{prefix}/inference/v1/models"));
        }
    }
    None
}

/// Supported LLM wire protocol formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum InferenceApiFormat {
    #[serde(rename = "openai-completions")]
    OpenaiCompletions,
    #[serde(rename = "openai-responses")]
    OpenaiResponses,
    #[serde(rename = "openai-codex-responses")]
    OpenaiCodexResponses,
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
    #[serde(rename = "google-generative-ai")]
    GoogleGenerativeAi,
    #[serde(rename = "google-interactions")]
    GoogleInteractions,
}

impl InferenceApiFormat {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::OpenaiCompletions => "openai-completions",
            Self::OpenaiResponses => "openai-responses",
            Self::OpenaiCodexResponses => "openai-codex-responses",
            Self::AnthropicMessages => "anthropic-messages",
            Self::GoogleGenerativeAi => "google-generative-ai",
            Self::GoogleInteractions => "google-interactions",
        }
    }

    pub const fn is_openai_family(&self) -> bool {
        matches!(
            self,
            Self::OpenaiCompletions | Self::OpenaiResponses | Self::OpenaiCodexResponses
        )
    }

    pub const fn suffix(&self) -> &'static str {
        match self {
            Self::OpenaiCompletions => "chat",
            Self::OpenaiResponses | Self::OpenaiCodexResponses => "responses",
            Self::AnthropicMessages => "anthropic",
            Self::GoogleGenerativeAi | Self::GoogleInteractions => "google",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "openai-completions" => Ok(Self::OpenaiCompletions),
            "openai-responses" => Ok(Self::OpenaiResponses),
            "openai-codex-responses" => Ok(Self::OpenaiCodexResponses),
            "anthropic-messages" => Ok(Self::AnthropicMessages),
            "google-generative-ai" => Ok(Self::GoogleGenerativeAi),
            "google-interactions" => Ok(Self::GoogleInteractions),
            other => Err(CoreError::validation(
                "invalid_api_format",
                format!("Unsupported inference api_format '{other}'"),
            )),
        }
    }
}

/// Authentication mechanism for an inference provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAuthKind {
    ApiKey,
    Oauth,
    None,
}

impl ProviderAuthKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::Oauth => "oauth",
            Self::None => "none",
        }
    }
}

/// Logical grouping of declarative presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderGroup {
    Vendor,
    Cloud,
    Relay,
    Local,
}

impl ProviderGroup {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Vendor => "vendor",
            Self::Cloud => "cloud",
            Self::Relay => "relay",
            Self::Local => "local",
        }
    }
}

/// Key requirement policy for a declarative preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKeyPolicy {
    Required,
    Optional,
    NoKey,
}

/// Endpoints declared by a provider preset across standard wire protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEndpointSet {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openai_completions: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openai_responses: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anthropic_messages: Option<&'static str>,
}

impl ProviderEndpointSet {
    /// Default protocol precedence: `openai-completions` -> `openai-responses` -> `anthropic-messages`.
    pub const fn default_api(&self) -> InferenceApiFormat {
        if self.openai_completions.is_some() {
            InferenceApiFormat::OpenaiCompletions
        } else if self.openai_responses.is_some() {
            InferenceApiFormat::OpenaiResponses
        } else {
            InferenceApiFormat::AnthropicMessages
        }
    }

    pub const fn url_for(&self, api: InferenceApiFormat) -> Option<&'static str> {
        match api {
            InferenceApiFormat::OpenaiCompletions => self.openai_completions,
            InferenceApiFormat::OpenaiResponses => self.openai_responses,
            InferenceApiFormat::AnthropicMessages => self.anthropic_messages,
            _ => None,
        }
    }
}

/// Static specification for one of the 7 built-in chat providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinProviderSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub default_api: InferenceApiFormat,
    pub base_url: &'static str,
    pub icon: &'static str,
    pub auth_kind: ProviderAuthKind,
    pub powered_by: Option<&'static str>,
    pub recommended_models: &'static [&'static str],
}

/// Static specification for one of the 43 declarative provider presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPresetSpec {
    pub id: &'static str,
    pub group: ProviderGroup,
    pub name: &'static str,
    pub icon: &'static str,
    pub catalog: Option<&'static str>,
    pub endpoints: ProviderEndpointSet,
    pub key_policy: ProviderKeyPolicy,
    pub key_url: &'static str,
}

impl ProviderPresetSpec {
    pub const fn no_key(&self) -> bool {
        matches!(self.key_policy, ProviderKeyPolicy::NoKey)
    }

    pub const fn key_optional(&self) -> bool {
        matches!(self.key_policy, ProviderKeyPolicy::Optional)
    }
}

/// 7 built-in chat providers (`BUILTIN_CHAT_PROVIDERS`).
pub const BUILTIN_CHAT_PROVIDERS: &[BuiltinProviderSpec] = &[
    BuiltinProviderSpec {
        id: "openai-codex",
        display_name: "Codex",
        default_api: InferenceApiFormat::OpenaiCodexResponses,
        base_url: "https://chatgpt.com/backend-api/codex",
        icon: "openai",
        auth_kind: ProviderAuthKind::Oauth,
        powered_by: None,
        recommended_models: &["gpt-5.4", "gpt-5.3-codex", "o4-mini"],
    },
    BuiltinProviderSpec {
        id: "claude-code",
        display_name: "Claude Code",
        default_api: InferenceApiFormat::AnthropicMessages,
        base_url: "https://api.anthropic.com",
        icon: "claude-color",
        auth_kind: ProviderAuthKind::Oauth,
        powered_by: None,
        recommended_models: &["claude-sonnet-4-5", "claude-opus-4-1"],
    },
    BuiltinProviderSpec {
        id: "google-ai-ultra",
        display_name: "Google AI Ultra",
        default_api: InferenceApiFormat::GoogleInteractions,
        base_url: "https://generativelanguage.googleapis.com",
        icon: "gemini-color",
        auth_kind: ProviderAuthKind::Oauth,
        powered_by: Some("pi"),
        recommended_models: &[
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-3.5-flash-lite",
        ],
    },
    BuiltinProviderSpec {
        id: "openai",
        display_name: "OpenAI",
        default_api: InferenceApiFormat::OpenaiResponses,
        base_url: "https://api.openai.com/v1",
        icon: "openai",
        auth_kind: ProviderAuthKind::ApiKey,
        powered_by: None,
        recommended_models: &["gpt-5", "gpt-4.1", "o4-mini"],
    },
    BuiltinProviderSpec {
        id: "anthropic",
        display_name: "Anthropic",
        default_api: InferenceApiFormat::AnthropicMessages,
        base_url: "https://api.anthropic.com",
        icon: "anthropic",
        auth_kind: ProviderAuthKind::ApiKey,
        powered_by: None,
        recommended_models: &["claude-sonnet-4-5", "claude-opus-4-1"],
    },
    BuiltinProviderSpec {
        id: "openrouter",
        display_name: "OpenRouter",
        default_api: InferenceApiFormat::OpenaiCompletions,
        base_url: "https://openrouter.ai/api/v1",
        icon: "openrouter",
        auth_kind: ProviderAuthKind::ApiKey,
        powered_by: None,
        recommended_models: &[
            "openrouter/auto",
            "~anthropic/claude-sonnet-latest",
            "~openai/gpt-sol-latest",
            "~google/gemini-pro-latest",
        ],
    },
    BuiltinProviderSpec {
        id: "opencode",
        display_name: "OpenCode Zen",
        default_api: InferenceApiFormat::OpenaiCompletions,
        base_url: "https://opencode.ai/inference/openai/v1",
        icon: "opencode",
        auth_kind: ProviderAuthKind::ApiKey,
        powered_by: None,
        recommended_models: &["glm-5.3", "kimi-k3", "claude-sonnet-5-5", "gpt-6.1-sol"],
    },
];

const fn local_chat_preset(
    id: &'static str,
    name: &'static str,
    icon: &'static str,
    url: &'static str,
) -> ProviderPresetSpec {
    ProviderPresetSpec {
        id,
        name,
        icon,
        group: ProviderGroup::Local,
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some(url),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Optional,
        key_url: "",
    }
}

/// 43 declarative provider presets (17 vendor + 5 cloud + 13 relay + 8 local).
pub const INFERENCE_PROVIDER_PRESETS: &[ProviderPresetSpec] = &[
    // --- 17 Vendors ---
    ProviderPresetSpec {
        id: "deepseek-api",
        group: ProviderGroup::Vendor,
        name: "DeepSeek",
        icon: "deepseek-color",
        catalog: Some("deepseek"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.deepseek.com/v1"),
            openai_responses: Some("https://api.deepseek.com/v1"),
            anthropic_messages: Some("https://api.deepseek.com/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.deepseek.com/api_keys",
    },
    ProviderPresetSpec {
        id: "gemini-api",
        group: ProviderGroup::Vendor,
        name: "Google Gemini",
        icon: "gemini-color",
        catalog: Some("google"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://aistudio.google.com/apikey",
    },
    ProviderPresetSpec {
        id: "xai-api",
        group: ProviderGroup::Vendor,
        name: "xAI",
        icon: "xai",
        catalog: Some("xai"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.x.ai/v1"),
            openai_responses: Some("https://api.x.ai/v1"),
            anthropic_messages: Some("https://api.x.ai"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.x.ai/",
    },
    ProviderPresetSpec {
        id: "mistral-api",
        group: ProviderGroup::Vendor,
        name: "Mistral",
        icon: "mistral-color",
        catalog: Some("mistral"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.mistral.ai/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.mistral.ai/api-keys/",
    },
    ProviderPresetSpec {
        id: "moonshot-api",
        group: ProviderGroup::Vendor,
        name: "Kimi",
        icon: "kimi",
        catalog: Some("moonshotai"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.moonshot.ai/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.moonshot.ai/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.moonshot.ai/console/api-keys",
    },
    ProviderPresetSpec {
        id: "moonshot-cn-api",
        group: ProviderGroup::Vendor,
        name: "Kimi (China)",
        icon: "kimi",
        catalog: Some("moonshotai-cn"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.moonshot.cn/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.moonshot.cn/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.moonshot.cn/console/api-keys",
    },
    ProviderPresetSpec {
        id: "zhipu-api",
        group: ProviderGroup::Vendor,
        name: "Zhipu GLM",
        icon: "zhipu-color",
        catalog: Some("zai"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://open.bigmodel.cn/api/paas/v4"),
            openai_responses: None,
            anthropic_messages: Some("https://open.bigmodel.cn/api/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://open.bigmodel.cn/usercenter/apikeys",
    },
    ProviderPresetSpec {
        id: "zai-api",
        group: ProviderGroup::Vendor,
        name: "Z.ai",
        icon: "zai",
        catalog: Some("zai"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.z.ai/api/paas/v4"),
            openai_responses: None,
            anthropic_messages: Some("https://api.z.ai/api/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://z.ai/manage-apikey/apikey-list",
    },
    ProviderPresetSpec {
        id: "minimax-api",
        group: ProviderGroup::Vendor,
        name: "MiniMax",
        icon: "minimax-color",
        catalog: Some("minimax"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.minimax.io/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.minimax.io/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://www.minimax.io/platform/user-center/basic-information/interface-key",
    },
    ProviderPresetSpec {
        id: "minimax-cn-api",
        group: ProviderGroup::Vendor,
        name: "MiniMax (China)",
        icon: "minimax-color",
        catalog: Some("minimax-cn"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.minimaxi.com/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.minimaxi.com/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.minimaxi.com/user-center/basic-information/interface-key",
    },
    ProviderPresetSpec {
        id: "stepfun-api",
        group: ProviderGroup::Vendor,
        name: "StepFun",
        icon: "stepfun-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.stepfun.ai/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.stepfun.ai"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.stepfun.ai/interface-key",
    },
    ProviderPresetSpec {
        id: "stepfun-cn-api",
        group: ProviderGroup::Vendor,
        name: "StepFun (China)",
        icon: "stepfun-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.stepfun.com/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.stepfun.com"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.stepfun.com/interface-key",
    },
    ProviderPresetSpec {
        id: "xiaomi-api",
        group: ProviderGroup::Vendor,
        name: "Xiaomi MiMo",
        icon: "xiaomimimo",
        catalog: Some("xiaomi"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.xiaomimimo.com/v1"),
            openai_responses: Some("https://api.xiaomimimo.com/v1"),
            anthropic_messages: Some("https://api.xiaomimimo.com/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://platform.xiaomimimo.com/",
    },
    ProviderPresetSpec {
        id: "longcat-api",
        group: ProviderGroup::Vendor,
        name: "LongCat",
        icon: "longcat",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.longcat.chat/openai/v1"),
            openai_responses: Some("https://api.longcat.chat/openai/v1"),
            anthropic_messages: Some("https://api.longcat.chat/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://longcat.chat/platform",
    },
    ProviderPresetSpec {
        id: "qwen-intl-api",
        group: ProviderGroup::Vendor,
        name: "Qwen",
        icon: "qwen-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://dashscope-intl.aliyuncs.com/apps/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://modelstudio.console.alibabacloud.com/?tab=api-key",
    },
    ProviderPresetSpec {
        id: "qwen-cn-api",
        group: ProviderGroup::Vendor,
        name: "Qwen (China)",
        icon: "qwen-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://dashscope.aliyuncs.com/compatible-mode/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://dashscope.aliyuncs.com/apps/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://bailian.console.aliyun.com/?apiKey=1",
    },
    ProviderPresetSpec {
        id: "groq-api",
        group: ProviderGroup::Vendor,
        name: "Groq",
        icon: "groq",
        catalog: Some("groq"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.groq.com/openai/v1"),
            openai_responses: Some("https://api.groq.com/openai/v1"),
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.groq.com/keys",
    },
    // --- 5 Cloud ---
    ProviderPresetSpec {
        id: "baidu-qianfan-api",
        group: ProviderGroup::Cloud,
        name: "Baidu Qianfan",
        icon: "baiducloud-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://qianfan.baidubce.com/v2"),
            openai_responses: Some("https://qianfan.baidubce.com/v2"),
            anthropic_messages: Some("https://qianfan.baidubce.com/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.bce.baidu.com/iam/#/iam/apikey/list",
    },
    ProviderPresetSpec {
        id: "tencent-tokenhub-api",
        group: ProviderGroup::Cloud,
        name: "Tencent Cloud TokenHub",
        icon: "tencentcloud-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://tokenhub.tencentmaas.com/v1"),
            openai_responses: Some("https://tokenhub.tencentmaas.com/v1"),
            anthropic_messages: Some("https://tokenhub.tencentmaas.com"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.cloud.tencent.com/tokenhub",
    },
    ProviderPresetSpec {
        id: "tencent-tokenhub-intl-api",
        group: ProviderGroup::Cloud,
        name: "Tencent Cloud TokenHub (Global)",
        icon: "tencentcloud-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://tokenhub-intl.tencentmaas.com/v1"),
            openai_responses: Some("https://tokenhub-intl.tencentmaas.com/v1"),
            anthropic_messages: Some("https://tokenhub-intl.tencentmaas.com"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.tencentcloud.com/tokenhub",
    },
    ProviderPresetSpec {
        id: "huawei-maas-api",
        group: ProviderGroup::Cloud,
        name: "Huawei Cloud MaaS",
        icon: "huaweicloud-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.modelarts-maas.com/openai/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.modelarts-maas.com/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.huaweicloud.com/modelarts/",
    },
    ProviderPresetSpec {
        id: "volcengine-ark-api",
        group: ProviderGroup::Cloud,
        name: "Volcengine Ark",
        icon: "volcengine-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://ark.cn-beijing.volces.com/api/v3"),
            openai_responses: Some("https://ark.cn-beijing.volces.com/api/v3"),
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://console.volcengine.com/ark/region:ark+cn-beijing/apiKey",
    },
    // --- 13 Relay / Aggregator ---
    ProviderPresetSpec {
        id: "together-api",
        group: ProviderGroup::Relay,
        name: "Together AI",
        icon: "together-color",
        catalog: Some("together"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.together.xyz/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://api.together.xyz/settings/api-keys",
    },
    ProviderPresetSpec {
        id: "fireworks-api",
        group: ProviderGroup::Relay,
        name: "Fireworks",
        icon: "fireworks-color",
        catalog: Some("fireworks"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.fireworks.ai/inference/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://fireworks.ai/account/api-keys",
    },
    ProviderPresetSpec {
        id: "siliconflow-cn-api",
        group: ProviderGroup::Relay,
        name: "SiliconFlow",
        icon: "siliconcloud-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.siliconflow.cn/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://cloud.siliconflow.cn/account/ak",
    },
    ProviderPresetSpec {
        id: "siliconflow-intl-api",
        group: ProviderGroup::Relay,
        name: "SiliconFlow (Global)",
        icon: "siliconcloud-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.siliconflow.com/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://cloud.siliconflow.com/account/ak",
    },
    ProviderPresetSpec {
        id: "nvidia-nim-api",
        group: ProviderGroup::Relay,
        name: "NVIDIA NIM",
        icon: "nvidia-color",
        catalog: Some("nvidia"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://integrate.api.nvidia.com/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://build.nvidia.com/settings/api-keys",
    },
    ProviderPresetSpec {
        id: "modelscope-api",
        group: ProviderGroup::Relay,
        name: "ModelScope",
        icon: "modelscope-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api-inference.modelscope.cn/v1"),
            openai_responses: Some("https://api-inference.modelscope.cn/v1"),
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://modelscope.cn/my/myaccesstoken",
    },
    ProviderPresetSpec {
        id: "ollama-cloud-api",
        group: ProviderGroup::Relay,
        name: "Ollama Cloud",
        icon: "ollama",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://ollama.com/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://ollama.com"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://ollama.com/settings/keys",
    },
    ProviderPresetSpec {
        id: "nous-api",
        group: ProviderGroup::Relay,
        name: "Nous Portal",
        icon: "nousresearch",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://inference-api.nousresearch.com/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://portal.nousresearch.com/api-keys",
    },
    ProviderPresetSpec {
        id: "aihubmix-api",
        group: ProviderGroup::Relay,
        name: "AiHubMix",
        icon: "aihubmix-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://aihubmix.com/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://aihubmix.com"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://aihubmix.com/token",
    },
    ProviderPresetSpec {
        id: "pipellm-api",
        group: ProviderGroup::Relay,
        name: "PipeLLM",
        icon: "pipellm-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.pipellm.ai/openai/v1"),
            openai_responses: Some("https://api.pipellm.ai/v1"),
            anthropic_messages: Some("https://api.pipellm.ai"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://pipellm.ai/dashboard/keys",
    },
    ProviderPresetSpec {
        id: "302ai-api",
        group: ProviderGroup::Relay,
        name: "302.AI",
        icon: "ai302-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://api.302.ai/v1"),
            openai_responses: None,
            anthropic_messages: Some("https://api.302.ai"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://302.ai/apis/list",
    },
    ProviderPresetSpec {
        id: "cherryin-api",
        group: ProviderGroup::Relay,
        name: "CherryIN",
        icon: "cherryin-color",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://open.cherryin.ai/v1"),
            openai_responses: Some("https://open.cherryin.ai/v1"),
            anthropic_messages: Some("https://open.cherryin.ai"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://open.cherryin.ai/console/token",
    },
    ProviderPresetSpec {
        id: "opencode-go-api",
        group: ProviderGroup::Relay,
        name: "OpenCode Go",
        icon: "opencode",
        catalog: Some("opencode-go"),
        endpoints: ProviderEndpointSet {
            openai_completions: Some("https://opencode.ai/inference/go/openai/v1"),
            openai_responses: Some("https://opencode.ai/inference/go/openai/v1"),
            anthropic_messages: Some("https://opencode.ai/inference/go/anthropic"),
        },
        key_policy: ProviderKeyPolicy::Required,
        key_url: "https://opencode.ai/console",
    },
    // --- 8 Local ---
    ProviderPresetSpec {
        id: "magpie-local",
        group: ProviderGroup::Local,
        name: "magpie",
        icon: "magpie",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("http://127.0.0.1:3425/v1"),
            openai_responses: Some("http://127.0.0.1:3425/v1"),
            anthropic_messages: Some("http://127.0.0.1:3425"),
        },
        key_policy: ProviderKeyPolicy::Optional,
        key_url: "",
    },
    ProviderPresetSpec {
        id: "ollama-local",
        group: ProviderGroup::Local,
        name: "Ollama",
        icon: "ollama",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("http://localhost:11434/v1"),
            openai_responses: None,
            anthropic_messages: Some("http://localhost:11434"),
        },
        key_policy: ProviderKeyPolicy::NoKey,
        key_url: "",
    },
    ProviderPresetSpec {
        id: "lmstudio-local",
        group: ProviderGroup::Local,
        name: "LM Studio",
        icon: "lmstudio",
        catalog: None,
        endpoints: ProviderEndpointSet {
            openai_completions: Some("http://localhost:1234/v1"),
            openai_responses: None,
            anthropic_messages: None,
        },
        key_policy: ProviderKeyPolicy::NoKey,
        key_url: "",
    },
    local_chat_preset(
        "mlx-lm-local",
        "MLX LM",
        "apple",
        "http://127.0.0.1:8080/v1",
    ),
    local_chat_preset("omlx-local", "oMLX", "omlx", "http://127.0.0.1:8000/v1"),
    local_chat_preset(
        "llama-cpp-local",
        "llama.cpp",
        "llama-cpp",
        "http://127.0.0.1:8080/v1",
    ),
    local_chat_preset(
        "localai-local",
        "LocalAI",
        "localai",
        "http://127.0.0.1:8080/v1",
    ),
    local_chat_preset(
        "vllm-local",
        "vLLM",
        "vllm-color",
        "http://127.0.0.1:8000/v1",
    ),
];

pub fn find_builtin_provider(id: &str) -> Option<&'static BuiltinProviderSpec> {
    BUILTIN_CHAT_PROVIDERS.iter().find(|p| p.id == id)
}

pub fn find_preset(id: &str) -> Option<&'static ProviderPresetSpec> {
    INFERENCE_PROVIDER_PRESETS.iter().find(|p| p.id == id)
}

/// Profiles persist their template key and independent UUID in the existing provider ID.
/// Only use the template key for vendor behavior. Credentials and selections use the full ID.
pub fn provider_template_id(id: &str) -> &str {
    if let Some((key, suffix)) = id.rsplit_once('.')
        && suffix.len() == 32
        && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        && (find_preset(key).is_some() || find_builtin_provider(key).is_some())
    {
        return key;
    }
    // Older profiles used the preset ID with an optional wire protocol suffix.
    if let Some((key, suffix)) = id.rsplit_once('-')
        && matches!(suffix, "chat" | "responses" | "anthropic")
        && find_preset(key).is_some()
    {
        return key;
    }
    id
}

pub const fn generic_icon_for_api(api: InferenceApiFormat) -> &'static str {
    match api {
        InferenceApiFormat::OpenaiCompletions => "generic-openai-chat",
        InferenceApiFormat::OpenaiResponses | InferenceApiFormat::OpenaiCodexResponses => {
            "generic-openai-responses"
        }
        InferenceApiFormat::AnthropicMessages => "generic-anthropic-messages",
        InferenceApiFormat::GoogleGenerativeAi | InferenceApiFormat::GoogleInteractions => {
            "gemini-color"
        }
    }
}

/// Validate provider ID against `^[a-z0-9][a-z0-9._-]{0,127}$`.
pub fn validate_provider_id(id: &str) -> Result<(), CoreError> {
    if id.is_empty() || id.len() > 128 {
        return Err(CoreError::validation(
            "invalid_provider_id",
            "Provider ID must be 1..=128 characters matching ^[a-z0-9][a-z0-9._-]{0,127}$",
        ));
    }
    let bytes = id.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err(CoreError::validation(
            "invalid_provider_id",
            "Provider ID must start with a lowercase letter or digit",
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-'))
    {
        return Err(CoreError::validation(
            "invalid_provider_id",
            "Provider ID contains invalid characters",
        ));
    }
    Ok(())
}

/// Derive a stable provider ID for a declarative preset and chosen protocol.
/// Default protocol keeps `preset.id`; alternative protocols append `-chat`, `-responses`, or `-anthropic`.
pub fn derive_preset_provider_id(
    preset: &ProviderPresetSpec,
    api: InferenceApiFormat,
) -> Result<String, CoreError> {
    if preset.endpoints.url_for(api).is_none() {
        return Err(CoreError::validation(
            "unsupported_preset_protocol",
            format!(
                "Preset '{}' does not declare protocol '{}'",
                preset.id,
                api.as_str()
            ),
        ));
    }
    let id = if preset.endpoints.default_api() == api {
        preset.id.to_owned()
    } else {
        format!("{}-{}", preset.id, api.suffix())
    };
    validate_provider_id(&id)?;
    Ok(id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomProviderIdError {
    EmptySlug,
}

/// Derive a `custom-<slug>` ID (slug up to 48 lowercase alphanumeric/hyphen chars).
pub fn derive_custom_provider_id(name: &str) -> Result<String, CoreError> {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        return Err(CoreError::validation(
            "invalid_provider_name",
            "Custom provider name must contain at least one ASCII letter or digit",
        ));
    }
    let id = format!("custom-{slug}");
    validate_provider_id(&id)?;
    Ok(id)
}

/// Normalize and validate an inference provider base URL (zero-IO pure parser).
///
/// Rules (`FP-061`):
/// - Must be `http://` or `https://` with non-empty host.
/// - Must NOT contain userinfo credentials (`user:pass@`), query string (`?`), or fragment (`#`).
/// - Must NOT point directly at concrete inference subpaths (`/chat/completions`, `/responses`, `/messages`, `/models`).
/// - Strips trailing slashes.
/// - For `openai-*` formats, auto-appends `/v1` when the URL path is empty.
/// - Validates `no_auth` is only enabled for `openai-*` formats.
pub fn normalize_and_validate_base_url(
    raw: &str,
    api: InferenceApiFormat,
    no_auth: bool,
) -> Result<String, CoreError> {
    if no_auth && !api.is_openai_family() {
        return Err(CoreError::validation(
            "invalid_no_auth",
            "noAuth is only supported for openai-* protocol providers",
        ));
    }
    let trimmed = raw.trim();
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http", r)
    } else {
        return Err(CoreError::validation(
            "invalid_base_url",
            "Base URL must start with http:// or https://",
        ));
    };

    if rest.contains('?') || rest.contains('#') {
        return Err(CoreError::validation(
            "invalid_base_url",
            "Base URL must not contain query parameters or fragments",
        ));
    }
    if rest.chars().any(char::is_whitespace) {
        return Err(CoreError::validation(
            "invalid_base_url",
            "Base URL must not contain whitespace",
        ));
    }

    let (authority, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };

    if authority.is_empty() {
        return Err(CoreError::validation(
            "invalid_base_url",
            "Base URL must include a host",
        ));
    }
    if authority.contains('@') {
        return Err(CoreError::validation(
            "invalid_base_url",
            "Base URL must not embed credentials",
        ));
    }

    let trimmed_path = path_raw.trim_end_matches('/');
    let lower_path = trimmed_path.to_ascii_lowercase();
    for forbidden in ["/chat/completions", "/responses", "/messages", "/models"] {
        if lower_path.ends_with(forbidden) {
            return Err(CoreError::validation(
                "invalid_base_url",
                format!("Base URL must not end with endpoint subpath '{forbidden}'"),
            ));
        }
    }

    let final_path = if trimmed_path.is_empty() && api.is_openai_family() {
        "/v1"
    } else {
        trimmed_path
    };

    Ok(format!("{scheme}://{authority}{final_path}"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn preset_catalog_has_exact_counts_and_unique_ids() {
        assert_eq!(BUILTIN_CHAT_PROVIDERS.len(), 7);
        assert_eq!(INFERENCE_PROVIDER_PRESETS.len(), 43);

        let vendor_cnt = INFERENCE_PROVIDER_PRESETS
            .iter()
            .filter(|p| p.group == ProviderGroup::Vendor)
            .count();
        let cloud_cnt = INFERENCE_PROVIDER_PRESETS
            .iter()
            .filter(|p| p.group == ProviderGroup::Cloud)
            .count();
        let relay_cnt = INFERENCE_PROVIDER_PRESETS
            .iter()
            .filter(|p| p.group == ProviderGroup::Relay)
            .count();
        let local_cnt = INFERENCE_PROVIDER_PRESETS
            .iter()
            .filter(|p| p.group == ProviderGroup::Local)
            .count();
        assert_eq!(
            (vendor_cnt, cloud_cnt, relay_cnt, local_cnt),
            (17, 5, 13, 8)
        );

        let mut ids = HashSet::new();
        for b in BUILTIN_CHAT_PROVIDERS {
            validate_provider_id(b.id).unwrap();
            assert!(ids.insert(b.id), "duplicate builtin id {}", b.id);
        }
        for p in INFERENCE_PROVIDER_PRESETS {
            validate_provider_id(p.id).unwrap();
            assert!(ids.insert(p.id), "duplicate preset id {}", p.id);
            let default_api = p.endpoints.default_api();
            let url = p
                .endpoints
                .url_for(default_api)
                .expect("default endpoint exists");
            normalize_and_validate_base_url(
                url,
                default_api,
                p.no_key() && default_api.is_openai_family(),
            )
            .unwrap_or_else(|e| panic!("preset {} invalid url {}: {}", p.id, url, e));
        }
    }

    #[test]
    fn profiles_use_template_behavior_without_changing_custom_ids() {
        for key in BUILTIN_CHAT_PROVIDERS
            .iter()
            .map(|b| b.id)
            .chain(INFERENCE_PROVIDER_PRESETS.iter().map(|p| p.id))
        {
            let id = format!("{key}.{}", uuid::Uuid::new_v4().simple());
            validate_provider_id(&id).unwrap();
            assert_eq!(provider_template_id(&id), key);
        }
        assert_eq!(
            provider_template_id("magpie-local-responses"),
            "magpie-local"
        );
        assert_eq!(
            provider_template_id("custom-office-responses"),
            "custom-office-responses"
        );
        assert_eq!(provider_template_id("openai.proxy"), "openai.proxy");
    }

    #[test]
    fn derives_preset_and_custom_provider_ids() {
        let deepseek = find_preset("deepseek-api").unwrap();
        assert_eq!(
            derive_preset_provider_id(deepseek, InferenceApiFormat::OpenaiCompletions).unwrap(),
            "deepseek-api"
        );
        assert_eq!(
            derive_preset_provider_id(deepseek, InferenceApiFormat::OpenaiResponses).unwrap(),
            "deepseek-api-responses"
        );
        assert_eq!(
            derive_preset_provider_id(deepseek, InferenceApiFormat::AnthropicMessages).unwrap(),
            "deepseek-api-anthropic"
        );

        let gemini = find_preset("gemini-api").unwrap();
        assert!(derive_preset_provider_id(gemini, InferenceApiFormat::AnthropicMessages).is_err());

        assert_eq!(
            derive_custom_provider_id("My Local vLLM!").unwrap(),
            "custom-my-local-vllm"
        );
        assert!(derive_custom_provider_id("!!!").is_err());
    }

    #[test]
    fn validates_base_urls_and_no_auth_rules() {
        assert_eq!(
            normalize_and_validate_base_url(
                "http://127.0.0.1:8080/",
                InferenceApiFormat::OpenaiCompletions,
                true
            )
            .unwrap(),
            "http://127.0.0.1:8080/v1"
        );
        assert_eq!(
            normalize_and_validate_base_url(
                "https://api.anthropic.com/",
                InferenceApiFormat::AnthropicMessages,
                false
            )
            .unwrap(),
            "https://api.anthropic.com"
        );
        assert!(
            normalize_and_validate_base_url(
                "https://api.anthropic.com",
                InferenceApiFormat::AnthropicMessages,
                true
            )
            .is_err()
        );
        for bad in [
            "ftp://example.com/v1",
            "https://user:pass@example.com/v1",
            "https://example.com/v1?key=1",
            "https://example.com/v1#frag",
            "https://api.openai.com/v1/chat/completions",
            "https://api.openai.com/v1/responses",
            "https://api.anthropic.com/v1/messages",
            "https://api.openai.com/v1/models",
        ] {
            assert!(
                normalize_and_validate_base_url(bad, InferenceApiFormat::OpenaiCompletions, false)
                    .is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn detects_opencode_providers_and_resolves_inference_models_urls() {
        assert!(is_opencode_provider("opencode", "https://example.com"));
        assert!(is_opencode_provider(
            "opencode-go-api-anthropic",
            "https://example.com"
        ));
        assert!(is_opencode_provider(
            "custom-my-oc",
            "https://opencode.ai/inference/openai/v1"
        ));
        assert!(!is_opencode_provider(
            "openai",
            "https://not-opencode.ai/v1"
        ));

        assert_eq!(
            resolve_opencode_models_url("https://opencode.ai/inference/openai/v1").as_deref(),
            Some("https://opencode.ai/inference/v1/models")
        );
        assert_eq!(
            resolve_opencode_models_url("https://opencode.ai/inference/anthropic").as_deref(),
            Some("https://opencode.ai/inference/v1/models")
        );
        assert_eq!(
            resolve_opencode_models_url("https://opencode.ai/inference/go/openai/v1").as_deref(),
            Some("https://opencode.ai/inference/go/v1/models")
        );
        assert_eq!(
            resolve_opencode_models_url("https://opencode.ai/inference/go/anthropic").as_deref(),
            Some("https://opencode.ai/inference/go/v1/models")
        );
        assert_eq!(
            resolve_opencode_models_url("https://api.openai.com/v1"),
            None
        );
    }
}
