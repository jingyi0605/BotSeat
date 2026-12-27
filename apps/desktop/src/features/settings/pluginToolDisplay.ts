/**
 * Spec 005.4 — Display text for plugin tools on the Settings "Tools & Permissions" page.
 * Prefers the server-provided bilingual `title`/`summary`, falling back to a humanized
 * tool name plus the tool's own description for third-party tools.
 */
import type { Locale } from "../../lib/theme";
import type { LazyToolEntry, PluginLocalizedTextView } from "../../lib/types";

export interface PluginToolDisplay {
  /** Title in the current UI language. */
  title: string;
  /** English title shown as a secondary label in the Chinese UI (null when redundant). */
  secondaryTitle: string | null;
  summary: string | null;
  pluginKey: string;
  toolName: string;
}

/** `send_text` → `Send text`, `SearchEmailThreads` → `Search email threads`. */
export function humanizeToolName(name: string): string {
  const words = name
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
    .split(/[\s_\-.]+/)
    .filter(Boolean)
    .map((w) => (/^[A-Z0-9]+$/.test(w) && w.length > 1 ? w : w.toLowerCase()));
  if (words.length === 0) return name;
  const first = words[0];
  words[0] = first.charAt(0).toUpperCase() + first.slice(1);
  return words.join(" ");
}

export function localizedText(
  text: PluginLocalizedTextView | null | undefined,
  locale: Locale,
): string | null {
  if (!text) return null;
  if (locale === "zh-CN" && text.zhCn && text.zhCn.trim()) return text.zhCn;
  return text.en && text.en.trim() ? text.en : null;
}

function splitToolId(tool: LazyToolEntry): { pluginKey: string; toolName: string } {
  if (tool.pluginKey && tool.toolName) {
    return { pluginKey: tool.pluginKey, toolName: tool.toolName };
  }
  const idx = tool.name.indexOf(":");
  return idx > 0
    ? { pluginKey: tool.name.slice(0, idx), toolName: tool.name.slice(idx + 1) }
    : { pluginKey: "", toolName: tool.name };
}

/** First sentence of a long description, capped for one-line display. */
function shortDescription(desc: string | null | undefined): string | null {
  if (!desc) return null;
  const clean = desc.replace(/\s+/g, " ").trim();
  if (!clean) return null;
  const first = clean.split(/(?<=[.!?。！？])\s/)[0] ?? clean;
  return first.length > 160 ? `${first.slice(0, 157)}…` : first;
}

export function pluginToolDisplay(tool: LazyToolEntry, locale: Locale): PluginToolDisplay {
  const { pluginKey, toolName } = splitToolId(tool);
  const fallbackTitle = humanizeToolName(toolName);
  const title = localizedText(tool.title, locale) ?? fallbackTitle;
  const englishTitle = tool.title?.en?.trim() || fallbackTitle;
  return {
    title,
    secondaryTitle: locale === "zh-CN" && englishTitle !== title ? englishTitle : null,
    summary: localizedText(tool.summary, locale) ?? shortDescription(tool.description),
    pluginKey,
    toolName,
  };
}

export function pluginDisplayName(tool: LazyToolEntry, locale: Locale): string {
  const { pluginKey } = splitToolId(tool);
  return localizedText(tool.pluginName, locale) ?? (pluginKey || tool.source);
}
