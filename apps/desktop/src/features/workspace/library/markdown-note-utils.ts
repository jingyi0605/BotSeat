/** Pure Markdown helpers for the Library Note editor (toolbar formatting, checklist extraction, @mention detection). */

export type MarkdownFormatAction =
  | "heading"
  | "bold"
  | "italic"
  | "bullet"
  | "checklist"
  | "code"
  | "quote"
  | "link";

export interface TextEditResult {
  value: string;
  selectionStart: number;
  selectionEnd: number;
}

/** Apply a Markdown toolbar action around the current textarea selection. */
export function applyMarkdownFormat(
  source: string,
  start: number,
  end: number,
  action: MarkdownFormatAction,
): TextEditResult {
  const safeStart = Math.max(0, Math.min(start, source.length));
  const safeEnd = Math.max(safeStart, Math.min(end, source.length));
  const before = source.slice(0, safeStart);
  const selected = source.slice(safeStart, safeEnd);
  const after = source.slice(safeEnd);

  const wrap = (prefix: string, suffix: string, placeholder: string): TextEditResult => {
    const body = selected || placeholder;
    const value = `${before}${prefix}${body}${suffix}${after}`;
    const nextStart = safeStart + prefix.length;
    return { value, selectionStart: nextStart, selectionEnd: nextStart + body.length };
  };

  const prefixLines = (prefix: string, placeholder: string): TextEditResult => {
    const lineStart = before.lastIndexOf("\n") + 1;
    const head = source.slice(0, lineStart);
    const block = source.slice(lineStart, safeEnd);
    if (!block) {
      const inserted = `${prefix}${placeholder}`;
      const value = `${head}${inserted}${after}`;
      return {
        value,
        selectionStart: lineStart + prefix.length,
        selectionEnd: lineStart + inserted.length,
      };
    }
    const updated = block
      .split("\n")
      .map((line) => (line.startsWith(prefix) ? line : `${prefix}${line}`))
      .join("\n");
    const value = `${head}${updated}${after}`;
    return {
      value,
      selectionStart: lineStart,
      selectionEnd: lineStart + updated.length,
    };
  };

  switch (action) {
    case "heading":
      return prefixLines("## ", "Heading");
    case "bold":
      return wrap("**", "**", "bold text");
    case "italic":
      return wrap("*", "*", "italic text");
    case "bullet":
      return prefixLines("- ", "List item");
    case "checklist":
      return prefixLines("- [ ] ", "To-do item");
    case "quote":
      return prefixLines("> ", "Quote");
    case "code": {
      if (selected.includes("\n") || !selected) {
        const body = selected || "code";
        const block = `\n\`\`\`\n${body}\n\`\`\`\n`;
        const value = `${before}${block}${after}`;
        const nextStart = safeStart + 5;
        return { value, selectionStart: nextStart, selectionEnd: nextStart + body.length };
      }
      return wrap("`", "`", "code");
    }
    case "link": {
      const label = selected || "link text";
      const inserted = `[${label}](https://)`;
      const value = `${before}${inserted}${after}`;
      const urlStart = safeStart + label.length + 3;
      return { value, selectionStart: urlStart, selectionEnd: urlStart + 8 };
    }
  }
}

/** Extract unchecked Markdown task items (`- [ ] ...`, `* [ ] ...`, `+ [ ] ...`) outside fenced code blocks. */
export function extractUncheckedMarkdownTodos(markdown: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  let inCodeFence = false;

  for (const rawLine of markdown.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) {
      inCodeFence = !inCodeFence;
      continue;
    }
    if (inCodeFence) continue;
    const match = trimmed.match(/^[-*+]\s+\[\s\]\s+(.+)$/);
    if (!match) continue;
    const title = match[1].trim();
    if (!title) continue;
    const key = title.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(title);
    if (out.length >= 20) break;
  }

  return out;
}

export interface NoteMentionQuery {
  query: string;
  start: number;
  end: number;
}

/** Detect an active `@query` mention token right before the caret position. */
export function detectNoteMentionQuery(text: string, caretPos: number): NoteMentionQuery | null {
  const safePos = Math.max(0, Math.min(caretPos, text.length));
  const before = text.slice(0, safePos);
  const match = before.match(/(?:^|\s)@([\p{L}\p{N}:._-]*)$/u);
  if (!match) return null;
  const full = match[0];
  const leadingSpace = full.startsWith("@") ? 0 : 1;
  return {
    query: match[1] ?? "",
    start: safePos - full.length + leadingSpace,
    end: safePos,
  };
}
