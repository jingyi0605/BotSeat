import { AlertCircle, AlertTriangle, Check, Loader2, MessageCircle } from "lucide-react";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";

export type NormalizedExternalDeliveryStatus =
  | "pending"
  | "sending"
  | "sent"
  | "failed"
  | "uncertain";

export interface ExternalDeliveryView {
  id: string;
  status: NormalizedExternalDeliveryStatus;
  platform: string | null;
  code: string | null;
}

const PLATFORM_RE = /^[a-z0-9][a-z0-9_-]{0,31}$/;

/** Extract the external source platform (`wechat`, `feishu`, `dingtalk`, `whatsapp`, ...) from message metadata. */
export function externalSourceOf(metadata: unknown): string | null {
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) return null;
  const external = (metadata as Record<string, unknown>).external;
  if (!external || typeof external !== "object" || Array.isArray(external)) return null;
  const platform = (external as Record<string, unknown>).platform;
  return typeof platform === "string" && PLATFORM_RE.test(platform) ? platform : null;
}

/** Extract the mirrored external delivery state from a Bot message's metadata (supports both BotSeat & OutcomeGo shapes). */
export function externalDeliveryOf(metadata: unknown): ExternalDeliveryView | null {
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) return null;
  const value = (metadata as Record<string, unknown>).externalDelivery;
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const rec = value as Record<string, unknown>;
  const id = typeof rec.id === "string" ? rec.id : "";
  const rawStatus = typeof rec.status === "string" ? rec.status.toLowerCase() : "";
  let status: NormalizedExternalDeliveryStatus | null = null;
  if (rawStatus === "delivered" || rawStatus === "sent") {
    status = "sent";
  } else if (
    rawStatus === "pending" ||
    rawStatus === "sending" ||
    rawStatus === "failed" ||
    rawStatus === "uncertain"
  ) {
    status = rawStatus;
  }
  if (!id || !status) return null;
  const rawPlatform = typeof rec.platform === "string" ? rec.platform : null;
  const platform = rawPlatform && PLATFORM_RE.test(rawPlatform) ? rawPlatform : null;
  const rawCode =
    typeof rec.code === "string" && rec.code.trim()
      ? rec.code.trim()
      : typeof rec.error === "string" && rec.error.trim()
        ? rec.error.trim()
        : null;
  return { id, status, platform, code: rawCode };
}

export function externalPlatformLabel(
  platform: string | null | undefined,
  locale: Locale,
): string {
  const t = (key: AppMessageKey) => translate(locale, key);
  if (!platform) return t("chatExtPlatformExternal");
  switch (platform) {
    case "wechat":
      return locale === "zh-CN" ? "微信" : "WeChat";
    case "feishu":
    case "feishu-bot":
      return locale === "zh-CN" ? "飞书" : "Feishu";
    case "dingtalk":
    case "dingtalk-bot":
      return locale === "zh-CN" ? "钉钉" : "DingTalk";
    case "whatsapp":
      return "WhatsApp";
    default:
      return platform.charAt(0).toUpperCase() + platform.slice(1);
  }
}

function deliveryReasonLabel(code: string | null, locale: Locale): string | null {
  if (!code) return null;
  const t = (key: AppMessageKey) => translate(locale, key);
  const lower = code.toLowerCase();
  if (lower.includes("timeout")) return t("chatExtReasonTimeout");
  if (lower.includes("wechat_session_expired")) return t("chatExtReasonSessionExpired");
  if (lower.includes("wechat_context_expired") || lower.includes("wechat_context_missing")) {
    return t("chatExtReasonContextExpired");
  }
  if (lower.includes("wechat_rate_limited")) return t("chatExtReasonRateLimited");
  switch (code) {
    case "external_delivery_timeout":
    case "external_delivery_timeout_60s":
      return t("chatExtReasonTimeout");
    case "external_delivery_transport":
    case "connector_transport_unavailable":
      return t("chatExtReasonTransport");
    case "external_delivery_unsupported":
      return t("chatExtReasonUnsupported");
    case "external_connection_unavailable":
      return t("chatExtReasonUnavailable");
    default:
      return code;
  }
}

/** Source tag displayed under an incoming external user message (e.g. "来自 微信" / "From WeChat"). */
export function ExternalSourceBadge({
  platform,
  locale,
}: {
  platform: string;
  locale: Locale;
}) {
  const label = translate(locale, "chatExtFromPlatform").replace(
    "{platform}",
    externalPlatformLabel(platform, locale),
  );
  return (
    <div
      className="mt-1 mr-1 inline-flex items-center gap-1 self-end rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2 py-0.5 text-micro text-[var(--text-tertiary)]"
      data-external-source={platform}
    >
      <MessageCircle className="h-3 w-3 shrink-0" strokeWidth={1.75} aria-hidden="true" />
      <span>{label}</span>
    </div>
  );
}

/** Outbound delivery status displayed under a Bot reply sent back to an external chat. */
export function ExternalDeliveryStatus({
  state,
  locale,
}: {
  state: ExternalDeliveryView;
  locale: Locale;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const platformName = state.platform ? externalPlatformLabel(state.platform, locale) : null;
  const reason = deliveryReasonLabel(state.code, locale);

  const label =
    state.status === "sent"
      ? platformName
        ? t("chatExtDeliverySentTo").replace("{platform}", platformName)
        : t("chatExtDeliverySent")
      : state.status === "failed"
        ? t("chatExtDeliveryFailed")
        : state.status === "uncertain"
          ? t("chatExtDeliveryUncertain")
          : platformName
            ? t("chatExtDeliverySendingTo").replace("{platform}", platformName)
            : t("chatExtDeliverySending");

  const toneClass =
    state.status === "failed"
      ? "text-[var(--status-danger-fg)]"
      : state.status === "uncertain"
        ? "text-[var(--status-warning-fg)]"
        : "text-[var(--text-tertiary)]";

  return (
    <div
      className={`mt-1 ml-0.5 inline-flex flex-wrap items-center gap-1 self-start text-micro ${toneClass}`}
      data-external-delivery={state.status}
      role={state.status === "failed" || state.status === "uncertain" ? "status" : undefined}
    >
      {state.status === "sent" ? (
        <Check className="h-3 w-3 shrink-0" strokeWidth={2} aria-hidden="true" />
      ) : state.status === "failed" ? (
        <AlertCircle className="h-3 w-3 shrink-0" strokeWidth={1.8} aria-hidden="true" />
      ) : state.status === "uncertain" ? (
        <AlertTriangle className="h-3 w-3 shrink-0" strokeWidth={1.8} aria-hidden="true" />
      ) : (
        <Loader2 className="h-3 w-3 shrink-0 animate-spin" strokeWidth={1.8} aria-hidden="true" />
      )}
      <span className="font-medium">{label}</span>
      {state.status === "uncertain" ? (
        <span>{`· ${t("chatExtDeliveryUncertainNote")}`}</span>
      ) : null}
      {reason && (state.status === "failed" || state.status === "uncertain") ? (
        <span className="break-all">{`· ${reason}`}</span>
      ) : null}
    </div>
  );
}
