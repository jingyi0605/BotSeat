import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { UserFormFieldSpec } from "../../lib/types";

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
