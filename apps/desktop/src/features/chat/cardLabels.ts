import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { ChatInteractiveCard, UserFormFieldSpec } from "../../lib/types";

// Match the longest suffix first so a service name can precede the credential type.
const credentialTypes: [string, AppMessageKey][] = [
  ["api_key", "cardApiKey"],
  ["api_token", "cardApiToken"],
  ["access_token", "cardAccessToken"],
  ["private_key", "cardPrivateKey"],
  ["client_secret", "cardClientSecret"],
  ["password", "cardPassword"],
  ["passwd", "cardPassword"],
  ["pwd", "cardPassword"],
  ["passphrase", "cardPassphrase"],
  ["token", "cardToken"],
  ["key", "cardKey"],
  ["secret", "cardCredential"],
  ["otp", "cardFormCode"],
  ["verification_code", "cardFormCode"],
];

function identifierWords(value: string) {
  return value.trim().replace(/([a-z])([A-Z])/g, "$1_$2").replace(/[._\s-]+/g, "_").toLowerCase();
}

function readableName(locale: Locale, id: string) {
  return id.split("_").map((word) => {
    if (["api", "ssh", "erp", "db", "id", "url", "vpn"].includes(word)) return word.toUpperCase();
    if (word === "vendor") return translate(locale, "cardVendor");
    if (word === "root") return word;
    if (word === "openai") return "OpenAI";
    return word.charAt(0).toUpperCase() + word.slice(1);
  }).join(" ");
}

export function credentialLabels(locale: Locale, name: string) {
  const id = identifierWords(name);
  const match = credentialTypes.find(([suffix]) => id === suffix || id.endsWith(`_${suffix}`));
  const label = translate(locale, match?.[1] ?? "cardCredential");
  const prefix = match ? id.slice(0, -match[0].length).replace(/_$/, "") : id;
  const service = id === "secret_value" ? "" : readableName(locale, prefix);
  const noun = locale === "en-US" && !label.startsWith("API") ? label.toLowerCase() : label;
  const placeholder = translateVars(locale, "cardSecretPlaceholder", {
    label: locale === "zh-CN" && /^[A-Z]/.test(noun) ? ` ${noun}` : noun,
  });
  return { title: service ? `${service} ${noun}` : label, label, placeholder };
}

const formLabels = new Map<string, AppMessageKey>([
  ["email", "cardFormEmail"], ["email_address", "cardFormEmail"],
  ["username", "cardFormUsername"], ["user_name", "cardFormUsername"],
  ["name", "cardFormName"], ["full_name", "cardFormName"],
  ["phone", "cardFormPhone"], ["phone_number", "cardFormPhone"], ["tel", "cardFormPhone"],
  ["address", "cardFormAddress"], ["verification_code", "cardFormCode"],
]);

export function formFieldLabel(locale: Locale, field: UserFormFieldSpec, index: number) {
  const id = field.id ?? field.key;
  if (field.label.trim() && field.label !== id) return field.label;
  const key = identifierWords(id);
  if (!key || /^field_\d+$/.test(key)) {
    if (field.type === "password") return translate(locale, "cardPassword");
    if (field.secret) return translate(locale, "cardCredential");
    return translateVars(locale, "cardFormField", { number: index + 1 });
  }
  if (field.secret || field.type === "password" || credentialTypes.some(([type]) => type === key)) {
    return credentialLabels(locale, id).title;
  }
  const message = formLabels.get(key);
  if (message) return translate(locale, message);
  return readableName(locale, key);
}

const storageActions = new Map<string, AppMessageKey>([
  ["storage_write", "cardStorageWrite"],
  ["storage_write_overwrite", "cardStorageOverwrite"],
  ["storage_mkdir", "cardStorageMkdir"],
  ["storage_move", "cardStorageMove"],
  ["storage_delete", "cardStorageDelete"],
]);

// The server also sends plain-text summaries for clients that cannot display cards.
// Only skip a known generated caption when the card itself presents its contents.
export function isCardCaption(card: ChatInteractiveCard, text: string) {
  const trimmed = text.trim();
  switch (card.kind) {
    case "question":
      return Boolean(card.prompt.trim()) && trimmed === card.prompt.trim();
    case "user_form":
      return (
        text === `Form request: ${card.title} — ${card.instruction ?? ""}` ||
        text === `Form request: ${card.title}` ||
        (Boolean(card.title.trim()) && trimmed === card.title.trim())
      );
    case "secret_input":
      return (
        trimmed === `Secret requested: ${card.title ?? card.secretName}` ||
        trimmed === `Secret requested: ${card.secretName}`
      );
    case "external_draft": {
      const draftSubject = card.draft?.subject?.trim();
      return (
        text === `External email draft: ${card.draft?.subject ?? ""}` ||
        (Boolean(draftSubject) && trimmed === draftSubject)
      );
    }
    case "computer_handoff":
      return (
        (Boolean(card.reason.trim()) && trimmed === card.reason.trim()) ||
        (Boolean(card.title.trim()) && trimmed === card.title.trim())
      );
    case "outcome_card":
      return (
        trimmed.startsWith("Goal · ") ||
        (Boolean(card.title.trim()) && trimmed === card.title.trim())
      );
    case "imessage_send":
      return text === "Send this message?";
    case "plugin_tool_write":
      return text === card.storageSummary ||
        text === `Approval required for plugin tool ${card.pluginKey}:${card.toolName}`;
    case "credential_read_approval":
      return (
        text ===
          `Approval requested to read [${card.fields.join(", ")}] for '${card.itemTitle}' (${card.accountLabel ?? ""}) to sign in on ${card.targetHostname}` ||
        /^Approval requested to read \[[^\]]*\] for '.*' \(.*\) to sign in on .+$/s.test(text)
      );
    case "routine_webhook_secret":
      return /^Approval requested to access webhook secret for routine '.*' \(.*\)$/s.test(text);
    default:
      return false;
  }
}

export function pluginSummary(locale: Locale, card: Extract<ChatInteractiveCard, { kind: "plugin_tool_write" }>) {
  const { toolName, storageSummary, pluginKey } = card;
  const key = storageActions.get(toolName);
  const action = key ? translate(locale, key) : toolName;
  if (!storageSummary) return [pluginKey, action].filter(Boolean).join(" · ");

  // Match format_storage_approval_summary, preserving arbitrary account and target text.
  const match = /^Storage approval required on '(.*)': (storage_\w+) \((.*)\)$/s.exec(storageSummary);
  if (!match || match[2] !== toolName || !key) return storageSummary;
  const target = match[3] === "(target)" ? translate(locale, "cardStorageUnknown") : match[3];
  return [match[1], action, target].join(" · ");
}

export function messageSendError(locale: Locale, device: string, error?: string | null) {
  switch (error) {
    case `Messages integration is disabled on ${device}. Enable it under BotSeat Settings -> Computer -> Messages on that Mac, then retry.`:
      return translateVars(locale, "cardMessageDisabled", { device });
    case `${device} requires macOS Automation permission for Messages. Grant it in BotSeat Settings -> Computer -> Messages on that Mac, then retry.`:
      return translateVars(locale, "cardMessagePermission", { device });
    case `Upgrade the BotSeat desktop client on ${device} to support attachment delivery.`:
      return translateVars(locale, "cardMessageUpgrade", { device });
    case "Frozen attachment snapshot could not be loaded":
    case "Frozen attachment digest mismatch":
      return translate(locale, "cardMessageAttachmentFailed");
    default:
      return error;
  }
}
