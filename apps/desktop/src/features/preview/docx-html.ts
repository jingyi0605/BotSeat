const ALLOWED_DOCX_TAGS = new Set([
  "p",
  "h1",
  "h2",
  "h3",
  "h4",
  "ul",
  "ol",
  "li",
  "strong",
  "em",
  "b",
  "i",
  "u",
  "br",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
  "blockquote",
  "code",
  "pre",
  "a",
]);

function escapeHtml(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function isSafeHref(raw: string): boolean {
  const trimmed = raw.trim();
  return /^(https?:\/\/|mailto:)/i.test(trimmed);
}

// Old BotSeat reports stored Markdown rows and list items as individual Word paragraphs.
// Only rebuild plain text blocks. Never parse document text as HTML.
function restoreReport(doc: Document) {
  const blocks = Array.from(doc.body.children);
  if (!blocks.every((block) => block.tagName === "P")) return;
  const lines = blocks.map((block) => block.childElementCount ? "" : block.textContent?.trim() ?? "");
  const row = (line = "") => line.startsWith("|") && line.endsWith("|") && line.length > 1
    ? line.slice(1, -1).split(/(?<!\\)\|/).map((s) => s.trim().replace(/\\\|/g, "|"))
    : [];
  const item = /^(?:([-*+])|(\d{1,9})\.)\s+(.+)$/;
  for (let i = 0; i < blocks.length; i++) {
    const block = blocks[i];
    if (block.childNodes.length === 1 && block.firstElementChild?.tagName === "STRONG") {
      const heading = doc.createElement(i === 0 ? "h1" : "h2");
      heading.textContent = block.textContent;
      block.replaceWith(heading);
      continue;
    }
    const match = item.exec(lines[i]);
    if (match) {
      const list = doc.createElement(match[1] ? "ul" : "ol");
      if (match[2] && match[2] !== "1") list.setAttribute("start", match[2]);
      block.before(list);
      while (i < blocks.length) {
        const next = item.exec(lines[i]);
        if (!next || Boolean(next[1]) !== Boolean(match[1])) break;
        const li = doc.createElement("li");
        li.textContent = next[3];
        list.append(li);
        blocks[i++].remove();
      }
      i--;
      continue;
    }
    const header = row(lines[i]);
    if (!header.length || header.length > 63) continue;
    const rule = row(lines[i + 1]);
    if (rule.length !== header.length || !rule.every((cell) => /^:?-{3,}:?$/.test(cell))
      || row(lines[i + 2]).length !== header.length) continue;
    const table = doc.createElement("table");
    const head = table.createTHead().insertRow();
    for (const title of header) {
      const th = doc.createElement("th");
      th.textContent = title;
      head.append(th);
    }
    block.replaceWith(table);
    blocks[++i].remove();
    const body = table.createTBody();
    while (i + 1 < blocks.length) {
      const cells = row(lines[i + 1]);
      if (cells.length !== header.length) break;
      const tr = body.insertRow();
      for (const cell of cells) tr.insertCell().textContent = cell;
      blocks[++i].remove();
    }
  }
}

/**
 * Strict DOM whitelist sanitizer for `mammoth.convertToHtml` output.
 * Preserves structural headings, lists, emphasis, and tables while stripping
 * scripts, styles, iframes, images with arbitrary schemes, and all event handlers.
 */
export function sanitizeDocxHtml(rawHtml: string, legacyReport = false): string {
  if (typeof DOMParser === "undefined") {
    return `<p>${escapeHtml(rawHtml.replace(/<[^>]+>/g, " ").trim())}</p>`;
  }
  const parser = new DOMParser();
  const doc = parser.parseFromString(rawHtml, "text/html");
  if (legacyReport) restoreReport(doc);

  const serializeNode = (node: Node): string => {
    if (node.nodeType === Node.TEXT_NODE) {
      return escapeHtml(node.textContent ?? "");
    }
    if (node.nodeType !== Node.ELEMENT_NODE) {
      return "";
    }
    const el = node as HTMLElement;
    const tag = el.tagName.toLowerCase();
    if (tag === "script" || tag === "style" || tag === "iframe" || tag === "object") {
      return "";
    }
    if (tag === "img") {
      const src = el.getAttribute("src") ?? "";
      return /^data:image\/(png|gif|jpeg|webp);base64,[a-z0-9+/=]+$/i.test(src)
        ? '<img alt="" loading="lazy" src="' + src + '">'
        : "";
    }
    const childrenHtml = Array.from(el.childNodes).map(serializeNode).join("");
    if (!ALLOWED_DOCX_TAGS.has(tag)) {
      return childrenHtml;
    }
    if (tag === "br") {
      return "<br />";
    }
    if (tag === "a") {
      const href = el.getAttribute("href") ?? "";
      if (isSafeHref(href)) {
        return `<a href="${escapeHtml(href)}" target="_blank" rel="noopener noreferrer">${childrenHtml}</a>`;
      }
      return childrenHtml;
    }
    if (tag === "ol") {
      const start = el.getAttribute("start");
      if (start && /^\d{1,9}$/.test(start)) return '<ol start="' + start + '">' + childrenHtml + "</ol>";
    }
    if (tag === "td" || tag === "th") {
      const spans = ["rowspan", "colspan"].map((key) => {
        const value = el.getAttribute(key);
        return value && /^[1-9]\d{0,3}$/.test(value) ? ' ' + key + '="' + value + '"' : "";
      }).join("");
      return `<${tag}${spans}>${childrenHtml}</${tag}>`;
    }
    return `<${tag}>${childrenHtml}</${tag}>`;
  };

  return Array.from(doc.body.childNodes).map(serializeNode).join("");
}
