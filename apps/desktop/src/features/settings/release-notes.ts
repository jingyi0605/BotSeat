import type { Locale } from "../../lib/theme";

type SectionLang = "en" | "zh" | "other";

function classifyHeading(title: string): SectionLang {
  const normalized = title.trim().toLowerCase();
  if (
    normalized === "english" ||
    normalized === "en" ||
    normalized === "en-us" ||
    normalized === "release notes (english)"
  ) {
    return "en";
  }
  if (
    normalized === "中文" ||
    normalized === "简体中文" ||
    normalized === "中文更新说明" ||
    normalized === "chinese" ||
    normalized === "zh" ||
    normalized === "zh-cn"
  ) {
    return "zh";
  }
  return "other";
}

function cleanSectionBody(lines: string[]): string {
  let start = 0;
  let end = lines.length;
  while (start < end && lines[start].trim() === "") start += 1;
  while (
    end > start &&
    (lines[end - 1].trim() === "" || /^-{3,}$/.test(lines[end - 1].trim()))
  ) {
    end -= 1;
  }
  return lines.slice(start, end).join("\n").trim();
}

/**
 * Extract only the release-notes section matching the active client locale (`zh-*` vs `en-*`)
 * from bilingual GitHub Release Notes (`## English` / `## 中文`), omitting trailing download
 * tables. Falls back cleanly to the original notes when no bilingual sections are present.
 */
export function selectLocalizedReleaseNotes(rawNotes: string, locale: Locale): string {
  const normalized = rawNotes.replace(/\r\n/g, "\n").trim();
  if (!normalized) return "";

  const lines = normalized.split("\n");
  let inFence = false;
  let currentLang: SectionLang | null = null;
  let buffer: string[] = [];
  let englishBody: string | null = null;
  let chineseBody: string | null = null;

  const flush = () => {
    if (currentLang === "en" && englishBody === null) {
      const cleaned = cleanSectionBody(buffer);
      if (cleaned) englishBody = cleaned;
    } else if (currentLang === "zh" && chineseBody === null) {
      const cleaned = cleanSectionBody(buffer);
      if (cleaned) chineseBody = cleaned;
    }
    buffer = [];
  };

  for (const line of lines) {
    const trimmed = line.trim();
    if (/^(`{3,}|~{3,})/.test(trimmed)) {
      inFence = !inFence;
      if (currentLang !== null) buffer.push(line);
      continue;
    }
    if (!inFence) {
      const match = /^##\s+(.+?)\s*#*\s*$/.exec(trimmed);
      if (match) {
        flush();
        currentLang = classifyHeading(match[1]);
        continue;
      }
    }
    if (currentLang !== null) {
      buffer.push(line);
    }
  }
  flush();

  const preferChinese = locale.toLowerCase().startsWith("zh");
  if (preferChinese) {
    if (chineseBody) return chineseBody;
    if (englishBody) return englishBody;
  } else {
    if (englishBody) return englishBody;
    if (chineseBody) return chineseBody;
  }

  return normalized;
}
