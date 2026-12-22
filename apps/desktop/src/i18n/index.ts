import type { Locale } from "../lib/theme";
import { EN_US } from "./en-US";
import { ZH_CN, type AppMessageKey } from "./zh-CN";

export const APP_MESSAGES = {
  "zh-CN": ZH_CN,
  "en-US": EN_US,
} as const;

export type { AppMessageKey };

export function translate(locale: Locale, key: AppMessageKey): string {
  return APP_MESSAGES[locale][key];
}
