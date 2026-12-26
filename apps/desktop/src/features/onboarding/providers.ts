import type { AppMessageKey } from "../../i18n";
import { BotSeatApiError } from "../../lib/api-client";
import type {
  ConnectedInferenceProvider,
  ConnectInferenceProviderInput,
  InferenceProviderPreset,
  InferenceProviderView,
  InferenceSettingsView,
  InferenceSelection,
} from "../../lib/types";

export type Translate = (key: AppMessageKey) => string;
export interface AiSummary {
  providerName: string;
  modelId: string;
  verified: boolean;
}

export interface ModelSource extends ConnectedInferenceProvider {
  icon: string;
  recommended?: string[];
  saved?: InferenceSelection;
  pinned?: string;
  autoTest?: boolean;
  draft?: Omit<ConnectInferenceProviderInput, "apiKey">;
}

export const families = {
  chatGPT: { name: "ChatGPT", icon: "openai", subscription: "openai-codex", key: "openai", detail: "aiChatGPT" },
  claude: { name: "Claude", icon: "claude-color", subscription: "claude-code", key: "anthropic", detail: "aiClaude" },
} as const;
export type ProviderFamily = (typeof families)[keyof typeof families];

export const keyLinks: Record<string, string> = {
  openai: "https://platform.openai.com/api-keys",
  anthropic: "https://console.anthropic.com/settings/keys",
  openrouter: "https://openrouter.ai/keys",
  opencode: "https://opencode.ai/console",
};

export const protocols = [
  { key: "openaiCompletions", format: "openai-completions", name: "OpenAI Chat Completions" },
  { key: "openaiResponses", format: "openai-responses", name: "OpenAI Responses" },
  { key: "anthropicMessages", format: "anthropic-messages", name: "Anthropic Messages" },
] as const;

export const groups = [
  ["vendor", "aiVendor"],
  ["cloud", "aiCloud"],
  ["relay", "aiRelay"],
  ["local", "aiLocal"],
] as const;

export function presetName(preset: InferenceProviderPreset, t: Translate) {
  switch (preset.id) {
    case "qwen-cn-api":
      return t("onbProvQwen");
    case "volcengine-ark-api":
      return t("onbProvArk");
    case "zhipu-api":
      return t("onbProvGlm");
    default:
      return preset.name;
  }
}

export const offers = [
  {
    id: "zhipu-api",
    model: "glm-4.7-flash",
    limits: "aiGlmLimits",
    url: "https://docs.bigmodel.cn/cn/guide/start/pricing",
  },
  {
    id: "siliconflow-cn-api",
    model: "Qwen/Qwen3-8B",
    limits: "aiQwenLimits",
    url: "https://docs.siliconflow.cn/docs/userguide/faqs/rate-limit-and-upgradation",
  },
  {
    id: "openrouter",
    model: "openrouter/free",
    limits: "aiRouterLimits",
    url: "https://openrouter.ai/docs/api/reference/limits",
  },
  {
    id: "groq-api",
    model: "openai/gpt-oss-20b",
    limits: "aiGroqLimits",
    url: "https://console.groq.com/docs/rate-limits",
  },
  {
    id: "gemini-api",
    model: "gemini-3.1-flash-lite",
    limits: "aiGeminiLimits",
    url: "https://ai.google.dev/gemini-api/docs/rate-limits",
  },
] as const;
export type Offer = (typeof offers)[number];

export function setupError(error: unknown, t: Translate) {
  if (error instanceof BotSeatApiError && error.code === "provider_key_rejected") return t("aiRejected");
  return error instanceof Error ? error.message : t("error");
}

export function draftFor(provider: InferenceProviderView): ModelSource["draft"] {
  return {
    providerId: provider.id,
    name: provider.displayName,
    baseUrl: provider.baseUrl,
    presetId: provider.presetId ?? (provider.isCustom ? undefined : provider.id),
    apiFormat: protocols.find((p) => p.format === provider.apiFormat)?.format,
  };
}

export function profileLabel(provider: InferenceProviderView, providers: InferenceProviderView[]) {
  if (provider.configured === false) return provider.displayName;
  const duplicate = providers.some(
    (p) => p.id !== provider.id && p.displayName === provider.displayName && p.configured !== false,
  );
  return duplicate ? `${provider.displayName} · ${provider.id.slice(-8)}` : provider.displayName;
}

export function sourceFor(
  view: InferenceSettingsView,
  provider: InferenceProviderView,
  pinned?: string,
): ModelSource {
  const saved = view.inference?.providerId === provider.id ? view.inference : undefined;
  return {
    id: provider.id,
    displayName: provider.displayName,
    icon: provider.icon,
    pinned,
    draft: provider.isCustom ? draftFor(provider) : undefined,
    saved,
    models: view.models,
    recommended: provider.recommendedModels,
    autoTest: !!(
      saved ||
      pinned ||
      (!provider.isCustom && (provider.presetId ?? provider.id) !== "opencode")
    ),
  };
}
