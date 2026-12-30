import { DOCS, type Doc, type Lang } from "./content";

function esc(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/** Linkify bare https URLs after escaping. */
function inline(text: string): string {
  return esc(text).replace(/https:\/\/[^\s<]+/g, (u) => `<a href="${u}">${u}</a>`);
}

function renderDoc(doc: Doc): string {
  const sections = doc.sections
    .map((s) => {
      const paras = (s.paragraphs ?? []).map((p) => `<p>${inline(p)}</p>`).join("");
      const items = s.items ? `<ul>${s.items.map((i) => `<li>${inline(i)}</li>`).join("")}</ul>` : "";
      return `<h2>${esc(s.heading)}</h2>${paras}${items}`;
    })
    .join("");
  return `<h1>${esc(doc.title)}</h1><p class="meta">${esc(doc.version)}</p>${sections}`;
}

/** `?lang=` wins; otherwise the first `Accept-Language` tag decides; default English. */
export function pickLang(acceptLanguage: string | null, override: string | null): Lang {
  const wanted = (override ?? acceptLanguage?.split(",")[0] ?? "").trim().toLowerCase();
  return wanted.startsWith("zh") ? "zh-CN" : "en-US";
}

export function renderPage(kind: "terms" | "privacy", lang: Lang): string {
  const other: Lang = lang === "zh-CN" ? "en-US" : "zh-CN";
  const switchLabel = lang === "zh-CN" ? "English" : "中文";
  return `<!doctype html><html lang="${lang === "zh-CN" ? "zh-CN" : "en"}"><head><meta charset="utf-8">` +
    `<meta name="viewport" content="width=device-width,initial-scale=1">` +
    `<title>${esc(DOCS[kind][lang].title)}</title>` +
    `<style>body{font:16px/1.7 system-ui,sans-serif;max-width:720px;margin:2rem auto;padding:0 1rem;color:#1d1d1f}` +
    `h1{font-size:1.5rem}h2{font-size:1.1rem;margin-top:1.8rem}.meta{color:#6e6e73}a{color:#0a64d8}` +
    `@media(prefers-color-scheme:dark){body{background:#1c1c1e;color:#f5f5f7}a{color:#6cb0ff}}</style></head><body>` +
    `<p><a href="?lang=${other}">${switchLabel}</a></p>${renderDoc(DOCS[kind][lang])}</body></html>`;
}
