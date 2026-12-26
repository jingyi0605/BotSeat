import { createContext } from "react";
import type { AccountPreferences } from "./api-client";
import type { AppearanceMode, Locale } from "./theme";

export const AccountPreferenceContext = createContext<{
  save: (patch: Partial<AccountPreferences>) => void;
  failed: boolean;
  streamBotReplies?: boolean;
  spaceName?: string;
} | null>(null);

export interface DeviceAppearance {
  theme: AppearanceMode;
  locale: Locale;
  disableNativeGlass: boolean;
}

export function readAppearance(scope: string, fallback: Partial<DeviceAppearance> = {}): DeviceAppearance {
  let value = fallback;
  try {
    value = JSON.parse(localStorage.getItem("botseat:appearance:" + scope) ?? "null") ?? fallback;
  } catch {
    // Storage may be unavailable in a private browser window.
  }
  return {
    theme: value.theme === "dark" || value.theme === "light" ? value.theme : "system",
    locale: value.locale === "en-US" ? "en-US" : "zh-CN",
    disableNativeGlass: value.disableNativeGlass === true,
  };
}

export function saveAppearance(scope: string, value: DeviceAppearance) {
  try {
    localStorage.setItem("botseat:appearance:" + scope, JSON.stringify(value));
  } catch {
    // Keep applying the current session's appearance.
  }
}
