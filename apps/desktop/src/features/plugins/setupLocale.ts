import type { Locale } from "../../lib/theme";
import type { PluginSetupField } from "../../lib/types";

/** Resolved, locale-aware presentation text for one manifest setup field. */
export interface LocalizedSetupField {
  label: string;
  description: string | null;
  placeholder: string;
}

/**
 * Pick the field text for the UI locale. Translations ship in the plugin directory's
 * `locales/<locale>.json`; the base (English) manifest text is the fallback.
 */
export function localizeSetupField(field: PluginSetupField, locale: Locale): LocalizedSetupField {
  const text = field.i18n?.[locale];
  return {
    label: text?.label || field.label || field.name,
    description: text?.description || field.description || null,
    placeholder: text?.placeholder || field.placeholder || "",
  };
}

/** Pick the connector setup instructions for the UI locale, falling back to the base text. */
export function localizeSetupInstructions(
  base: string | null | undefined,
  i18n: Record<string, string> | undefined,
  locale: Locale,
): string | null {
  return i18n?.[locale] || base || null;
}

/**
 * Connections are created with the English plugin name as their default account label;
 * show the localized plugin name for those untouched defaults.
 */
export function localizeAccountLabel(
  label: string,
  plugin: { name: string; nameEn?: string },
  locale: Locale,
): string {
  if (label && plugin.nameEn && label === plugin.nameEn) {
    return locale === "en-US" ? plugin.nameEn : plugin.name;
  }
  return label;
}
