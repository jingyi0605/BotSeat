import { Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { Check, Copy, ExternalLink, Globe, ZoomIn, ZoomOut } from "lucide-react";
import { Button, lazyWithRetry, MarkdownText } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { AppearanceMode, Locale } from "../../lib/theme";
import type { PreviewDocumentTarget } from "../../lib/types";
import { RichBlockSkeleton, type RichSkeletonKind } from "../rich/RichBlockSkeleton";

const LazyChartBlock = lazyWithRetry(() =>
  import("../rich/ChartBlock").then((m) => ({ default: m.ChartBlock })),
);
const LazyDataTableBlock = lazyWithRetry(() =>
  import("../rich/DataTableBlock").then((m) => ({ default: m.DataTableBlock })),
);
const LazyHtmlPreviewBlock = lazyWithRetry(() =>
  import("../rich/HtmlPreviewBlock").then((m) => ({ default: m.HtmlPreviewBlock })),
);

export interface RichMarkdownProps {
  content: string;
  locale: Locale;
  appearance: AppearanceMode;
  compact?: boolean;
  className?: string;
  bridge?: HostBridge;
  api?: WorkspaceApi | null;
  onPreviewAttachment?: (doc: PreviewDocumentTarget) => void;
  /** Enable rich blocks for bot messages, plans and deliverables (default: false). */
  richBlocks?: boolean;
  /** True while rendering an active streaming preview bubble so unclosed rich fences show skeletons. */
  streaming?: boolean;
}

const HTTP_URL_REGEX = /https?:\/\/[^\s<>()\]"']+/g;

function extractUniquePublicUrls(content: string): string[] {
  const matches = content.match(HTTP_URL_REGEX) ?? [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of matches) {
    const cleaned = raw.replace(/[.,;:!?]+$/, "");
    try {
      const parsed = new URL(cleaned);
      const h = parsed.hostname.toLowerCase();
      if (h === "localhost" || h === "127.0.0.1" || h.endsWith(".local")) continue;
      if (!seen.has(parsed.href)) {
        seen.add(parsed.href);
        out.push(parsed.href);
        if (out.length >= 3) break;
      }
    } catch {
      // Ignore malformed URLs
    }
  }
  return out;
}

function LinkFaviconChips({ urls, bridge }: { urls: string[]; bridge: HostBridge }) {
  const [icons, setIcons] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!bridge.isDesktop || !bridge.fetchLinkFavicon || urls.length === 0) return;
    let cancelled = false;
    for (const u of urls) {
      void bridge
        .fetchLinkFavicon(u)
        .then((res) => {
          if (cancelled || !res.cachePath) return;
          const src = convertFileSrc(res.cachePath);
          setIcons((prev) => ({ ...prev, [u]: src }));
        })
        .catch(() => {});
    }
    return () => {
      cancelled = true;
    };
  }, [bridge, urls]);

  if (!bridge.isDesktop || urls.length === 0) return null;

  return (
    <div className="flex flex-wrap items-center gap-1.5 pt-1" data-testid="link-favicon-chips">
      {urls.map((u) => {
        let host = u;
        try {
          host = new URL(u).hostname;
        } catch {
          // fallback
        }
        const iconSrc = icons[u];
        return (
          <a
            key={u}
            href={u}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] hover:bg-[var(--bg-surface-hover)] text-micro text-[var(--text-secondary)] max-w-[240px]"
          >
            {iconSrc ? (
              <img src={iconSrc} alt="" className="w-3.5 h-3.5 rounded-[2px] shrink-0" />
            ) : (
              <Globe className="w-3 h-3 shrink-0" strokeWidth={1.75} />
            )}
            <span className="truncate">{host}</span>
            <ExternalLink className="w-2.5 h-2.5 shrink-0 opacity-60" strokeWidth={1.75} />
          </a>
        );
      })}
    </div>
  );
}

export type RichSegment =
  | { kind: "markdown"; text: string }
  | { kind: "math"; tex: string; closed: boolean }
  | { kind: "mermaid"; chart: string; closed: boolean }
  | { kind: "code"; lang: string; code: string; closed: boolean }
  | { kind: "rich"; richKind: RichSkeletonKind; code: string; closed: boolean; title?: string };

const RICH_LANGS: ReadonlySet<string> = new Set<RichSkeletonKind>([
  "chart",
  "datatable",
  "html-preview",
]);

function parseOpeningFence(line: string): { char: string; len: number; info: string } | null {
  const m = line.match(/^( {0,3})(`{3,}|~{3,})(.*)$/);
  if (!m) return null;
  const fence = m[2]!;
  const char = fence[0]!;
  const info = (m[3] ?? "").trim();
  if (char === "`" && info.includes("`")) return null;
  return { char, len: fence.length, info };
}

/** Extracts optional title metadata from a rich fence info string (e.g. `html-preview title="Title"`). */
export function parseRichFenceTitle(info: string): string | undefined {
  const rest = info.trim().replace(/^\S+/, "").trim();
  if (!rest) return undefined;
  const quoted = rest.match(/(?:^|\s)title\s*=\s*(?:"([^"]*)"|'([^']*)')/i);
  if (quoted) {
    const value = (quoted[1] ?? quoted[2] ?? "").replace(/\s+/g, " ").trim();
    return value || undefined;
  }
  const unquoted = rest.match(/(?:^|\s)title\s*=\s*(.+)$/i);
  if (unquoted) {
    const value = (unquoted[1] ?? "").replace(/\s+/g, " ").trim();
    return value || undefined;
  }
  const bare = rest.replace(/^["']|["']$/g, "").replace(/\s+/g, " ").trim();
  return bare || undefined;
}

function isClosingFence(line: string, char: string, minLen: number): boolean {
  const m = line.match(/^ {0,3}(`{3,}|~{3,})[ \t]*$/);
  if (!m) return false;
  const fence = m[1]!;
  return fence[0] === char && fence.length >= minLen;
}

// Serialize Mermaid `initialize` + `render` calls globally to avoid theme races
let mermaidRenderChain: Promise<unknown> = Promise.resolve();

/**
 * Small LRU caches for rendered KaTeX / Mermaid / Shiki output. A block that remounts with the
 * same source (streaming bubble replaced by its persisted message, reopening a conversation)
 * paints its final output on the first frame instead of flashing raw source first.
 */
const RENDER_CACHE_LIMIT = 200;
const mathHtmlCache = new Map<string, string>();
const mermaidSvgCache = new Map<string, string>();
const shikiHtmlCache = new Map<string, string>();

type ShikiLangLoader = () => Promise<{ default: unknown }>;
export interface ShikiLangEntry {
  id: string;
  load: ShikiLangLoader;
}

const loadJavaScript: ShikiLangLoader = () => import("shiki/langs/javascript.mjs");
const loadTypeScript: ShikiLangLoader = () => import("shiki/langs/typescript.mjs");
const loadBash: ShikiLangLoader = () => import("shiki/langs/bash.mjs");
const loadPython: ShikiLangLoader = () => import("shiki/langs/python.mjs");
const loadRust: ShikiLangLoader = () => import("shiki/langs/rust.mjs");
const loadCpp: ShikiLangLoader = () => import("shiki/langs/cpp.mjs");
const loadCsharp: ShikiLangLoader = () => import("shiki/langs/csharp.mjs");
const loadRuby: ShikiLangLoader = () => import("shiki/langs/ruby.mjs");
const loadYaml: ShikiLangLoader = () => import("shiki/langs/yaml.mjs");
const loadMarkdown: ShikiLangLoader = () => import("shiki/langs/markdown.mjs");
const loadDocker: ShikiLangLoader = () => import("shiki/langs/docker.mjs");
const loadPowerShell: ShikiLangLoader = () => import("shiki/langs/powershell.mjs");
const loadMake: ShikiLangLoader = () => import("shiki/langs/make.mjs");
const loadHcl: ShikiLangLoader = () => import("shiki/langs/hcl.mjs");

export const SHIKI_LANG_LOADERS: Record<string, ShikiLangEntry> = {
  javascript: { id: "javascript", load: loadJavaScript },
  js: { id: "javascript", load: loadJavaScript },
  typescript: { id: "typescript", load: loadTypeScript },
  ts: { id: "typescript", load: loadTypeScript },
  tsx: { id: "tsx", load: () => import("shiki/langs/tsx.mjs") },
  jsx: { id: "jsx", load: () => import("shiki/langs/jsx.mjs") },
  json: { id: "json", load: () => import("shiki/langs/json.mjs") },
  jsonc: { id: "jsonc", load: () => import("shiki/langs/jsonc.mjs") },
  bash: { id: "shellscript", load: loadBash },
  sh: { id: "shellscript", load: loadBash },
  shell: { id: "shellscript", load: loadBash },
  zsh: { id: "shellscript", load: loadBash },
  python: { id: "python", load: loadPython },
  py: { id: "python", load: loadPython },
  rust: { id: "rust", load: loadRust },
  rs: { id: "rust", load: loadRust },
  go: { id: "go", load: () => import("shiki/langs/go.mjs") },
  java: { id: "java", load: () => import("shiki/langs/java.mjs") },
  c: { id: "c", load: () => import("shiki/langs/c.mjs") },
  cpp: { id: "cpp", load: loadCpp },
  "c++": { id: "cpp", load: loadCpp },
  csharp: { id: "csharp", load: loadCsharp },
  cs: { id: "csharp", load: loadCsharp },
  swift: { id: "swift", load: () => import("shiki/langs/swift.mjs") },
  kotlin: { id: "kotlin", load: () => import("shiki/langs/kotlin.mjs") },
  ruby: { id: "ruby", load: loadRuby },
  rb: { id: "ruby", load: loadRuby },
  php: { id: "php", load: () => import("shiki/langs/php.mjs") },
  sql: { id: "sql", load: () => import("shiki/langs/sql.mjs") },
  yaml: { id: "yaml", load: loadYaml },
  yml: { id: "yaml", load: loadYaml },
  toml: { id: "toml", load: () => import("shiki/langs/toml.mjs") },
  html: { id: "html", load: () => import("shiki/langs/html.mjs") },
  css: { id: "css", load: () => import("shiki/langs/css.mjs") },
  scss: { id: "scss", load: () => import("shiki/langs/scss.mjs") },
  xml: { id: "xml", load: () => import("shiki/langs/xml.mjs") },
  markdown: { id: "markdown", load: loadMarkdown },
  md: { id: "markdown", load: loadMarkdown },
  diff: { id: "diff", load: () => import("shiki/langs/diff.mjs") },
  docker: { id: "docker", load: loadDocker },
  dockerfile: { id: "docker", load: loadDocker },
  graphql: { id: "graphql", load: () => import("shiki/langs/graphql.mjs") },
  ini: { id: "ini", load: () => import("shiki/langs/ini.mjs") },
  powershell: { id: "powershell", load: loadPowerShell },
  ps1: { id: "powershell", load: loadPowerShell },
  lua: { id: "lua", load: () => import("shiki/langs/lua.mjs") },
  makefile: { id: "make", load: loadMake },
  make: { id: "make", load: loadMake },
  nginx: { id: "nginx", load: () => import("shiki/langs/nginx.mjs") },
  hcl: { id: "hcl", load: loadHcl },
  terraform: { id: "hcl", load: loadHcl },
  proto: { id: "proto", load: () => import("shiki/langs/proto.mjs") },
};

type ShikiCoreInstance = Awaited<
  ReturnType<typeof import("shiki/core").createHighlighterCore>
>;
let shikiHighlighterPromise: Promise<ShikiCoreInstance> | null = null;

async function getShikiHighlighter(): Promise<ShikiCoreInstance> {
  if (!shikiHighlighterPromise) {
    shikiHighlighterPromise = (async () => {
      const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, darkTheme, lightTheme] =
        await Promise.all([
          import("shiki/core"),
          import("shiki/engine/javascript"),
          import("shiki/themes/github-dark.mjs"),
          import("shiki/themes/github-light.mjs"),
        ]);
      return createHighlighterCore({
        themes: [darkTheme.default, lightTheme.default],
        langs: [],
        engine: createJavaScriptRegexEngine(),
      });
    })().catch((err) => {
      shikiHighlighterPromise = null;
      throw err;
    });
  }
  return shikiHighlighterPromise;
}

export async function highlightCodeWithShiki(
  source: string,
  lang: string,
  theme: "github-dark" | "github-light",
): Promise<string> {
  const highlighter = await getShikiHighlighter();
  const key = lang.trim().toLowerCase();
  const entry = SHIKI_LANG_LOADERS[key];
  let resolvedLang = "text";
  if (entry) {
    const loaded = new Set(highlighter.getLoadedLanguages());
    if (!loaded.has(entry.id)) {
      const mod = await entry.load();
      await highlighter.loadLanguage(mod.default as never);
    }
    resolvedLang = entry.id;
  }
  return highlighter.codeToHtml(source, { lang: resolvedLang, theme });
}

function cacheGet(cache: Map<string, string>, key: string): string | undefined {
  const value = cache.get(key);
  if (value !== undefined) {
    cache.delete(key);
    cache.set(key, value);
  }
  return value;
}

function cacheSet(cache: Map<string, string>, key: string, value: string): void {
  cache.delete(key);
  cache.set(key, value);
  if (cache.size > RENDER_CACHE_LIMIT) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
}

function useResolvedDark(appearance: AppearanceMode): boolean {
  const [systemDark, setSystemDark] = useState<boolean>(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
    return window.matchMedia("(prefers-color-scheme: dark)").matches;
  });

  useEffect(() => {
    if (appearance !== "system") return;
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    setSystemDark(mq.matches);
    const handler = (event: MediaQueryListEvent) => setSystemDark(event.matches);
    mq.addEventListener?.("change", handler);
    return () => mq.removeEventListener?.("change", handler);
  }, [appearance]);

  return appearance === "dark" || (appearance === "system" && systemDark);
}

/**
 * Splits streaming Markdown into plain editorial segments plus specialized
 * lazy-loaded rich blocks (`$$...$$` / `\[...\]` block KaTeX, ```mermaid,
 * `chart`, `datatable`, `html-preview`, and fenced language code blocks for Shiki).
 *
 * Follows CommonMark fenced code block rules (backtick and tilde fences of any
 * length >= 3; closing fence requires same character and length >= opening fence)
 * and records `closed` explicitly so streaming previews can show skeletons for
 * unclosed rich blocks while historical messages show source code.
 */
export function splitRichSegments(source: string): RichSegment[] {
  const normalized = source.replace(/\r\n?/g, "\n");
  const lines = normalized.split("\n");
  const segments: RichSegment[] = [];
  let plainBuf: string[] = [];

  const flushPlain = () => {
    if (plainBuf.length > 0) {
      const joined = plainBuf.join("\n").trim();
      if (joined) {
        segments.push({ kind: "markdown", text: joined });
      }
      plainBuf = [];
    }
  };

  let i = 0;
  while (i < lines.length) {
    const rawLine = lines[i]!;
    const trimmed = rawLine.trim();

    // Block math: $$ ... $$ or \[ ... \]
    if (trimmed.startsWith("$$") || trimmed.startsWith("\\[")) {
      flushPlain();
      const isBracket = trimmed.startsWith("\\[");
      const openDelim = isBracket ? "\\[" : "$$";
      const closeDelim = isBracket ? "\\]" : "$$";
      if (trimmed.length > openDelim.length + closeDelim.length && trimmed.endsWith(closeDelim)) {
        const inner = trimmed.slice(openDelim.length, trimmed.length - closeDelim.length).trim();
        segments.push({ kind: "math", tex: inner, closed: true });
        i += 1;
        continue;
      }
      const texLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i]!.trim().startsWith(closeDelim)) {
        texLines.push(lines[i]!);
        i += 1;
      }
      const closed = i < lines.length;
      if (closed) i += 1;
      segments.push({ kind: "math", tex: texLines.join("\n").trim(), closed });
      continue;
    }

    // Fenced code, mermaid, or rich block (CommonMark rules)
    const open = parseOpeningFence(rawLine);
    if (open) {
      const lang = (open.info.split(/\s+/)[0] ?? "").toLowerCase();
      const buf: string[] = [];
      let closed = false;
      i += 1;
      while (i < lines.length) {
        if (isClosingFence(lines[i]!, open.char, open.len)) {
          closed = true;
          i += 1;
          break;
        }
        buf.push(lines[i]!);
        i += 1;
      }

      if (RICH_LANGS.has(lang)) {
        flushPlain();
        const title = lang === "html-preview" ? parseRichFenceTitle(open.info) : undefined;
        segments.push({
          kind: "rich",
          richKind: lang as RichSkeletonKind,
          code: buf.join("\n"),
          closed,
          ...(title ? { title } : {}),
        });
      } else if (lang === "mermaid") {
        flushPlain();
        segments.push({ kind: "mermaid", chart: buf.join("\n"), closed });
      } else if (lang) {
        flushPlain();
        segments.push({ kind: "code", lang, code: buf.join("\n"), closed });
      } else {
        // Plain untagged fenced code block stays in Markdown verbatim so inner example fences stay intact
        plainBuf.push(rawLine, ...buf);
        if (closed) {
          plainBuf.push(open.char.repeat(open.len));
        }
      }
      continue;
    }

    plainBuf.push(rawLine);
    i += 1;
  }

  flushPlain();
  return segments;
}

function LazyMath({
  tex,
  displayMode,
  pending = false,
}: {
  tex: string;
  displayMode: boolean;
  /** Block math still streaming: show its source instead of rendering half a formula in red. */
  pending?: boolean;
}) {
  const cacheKey = `${displayMode ? "block" : "inline"}\u0000${tex}`;
  const [renderedHtml, setRenderedHtml] = useState<string | null>(
    () => cacheGet(mathHtmlCache, cacheKey) ?? null,
  );

  useEffect(() => {
    if (pending) return;
    const cached = cacheGet(mathHtmlCache, cacheKey);
    if (cached !== undefined) {
      setRenderedHtml(cached);
      return;
    }
    let cancelled = false;
    void Promise.all([import("katex"), import("katex/dist/katex.min.css")])
      .then(([katexMod]) => {
        if (cancelled) return;
        const katex = katexMod.default;
        const html = katex.renderToString(tex, {
          displayMode,
          throwOnError: false,
          strict: false,
        });
        cacheSet(mathHtmlCache, cacheKey, html);
        setRenderedHtml(html);
      })
      .catch(() => {
        if (!cancelled) setRenderedHtml(null);
      });
    return () => {
      cancelled = true;
    };
  }, [cacheKey, tex, displayMode, pending]);

  if (!displayMode) {
    return (
      <span data-testid="rich-katex-inline" className="inline-block align-baseline mx-0.5">
        {renderedHtml ? (
          <span dangerouslySetInnerHTML={{ __html: renderedHtml }} />
        ) : (
          <code className="font-mono text-body-sm text-[var(--text-primary)]">{tex}</code>
        )}
      </span>
    );
  }

  return (
    <div
      data-testid="rich-katex-block"
      className="my-2 px-4 py-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] overflow-x-auto text-center"
    >
      {renderedHtml && !pending ? (
        <div dangerouslySetInnerHTML={{ __html: renderedHtml }} />
      ) : (
        <code className="font-mono text-body-sm text-[var(--text-primary)]">{tex}</code>
      )}
    </div>
  );
}

function LazyMermaidBlock({
  chart,
  isDark,
  locale,
  streaming = false,
}: {
  chart: string;
  isDark: boolean;
  locale: Locale;
  /** While the diagram source is still streaming, a failed partial render keeps the last good SVG. */
  streaming?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const cacheKey = `${isDark ? "dark" : "light"}\u0000${chart}`;
  const [svg, setSvg] = useState<string | null>(() => cacheGet(mermaidSvgCache, cacheKey) ?? null);
  const [zoom, setZoom] = useState(1);

  useEffect(() => {
    const cached = cacheGet(mermaidSvgCache, cacheKey);
    if (cached !== undefined) {
      setSvg(cached);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      mermaidRenderChain = mermaidRenderChain
        .then(async () => {
          if (cancelled) return;
          const mod = await import("mermaid");
          if (cancelled) return;
          const mermaid = mod.default;
          mermaid.initialize({
            startOnLoad: false,
            securityLevel: "strict",
            theme: isDark ? "dark" : "default",
          });
          const id = `bs-mermaid-${Math.random().toString(36).slice(2, 9)}`;
          try {
            const out = await mermaid.render(id, chart);
            cacheSet(mermaidSvgCache, cacheKey, out.svg);
            if (!cancelled) setSvg(out.svg);
          } catch {
            if (!cancelled && !streaming) setSvg(null);
          } finally {
            document.getElementById(`d${id}`)?.remove();
            document.getElementById(id)?.remove();
          }
        })
        .catch(() => {
          if (!cancelled && !streaming) setSvg(null);
        });
    }, 180);

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [cacheKey, chart, isDark, streaming]);

  return (
    <div
      data-testid="rich-mermaid-block"
      className="my-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-canvas-elevated)] overflow-hidden"
    >
      <div className="px-3 py-1.5 border-b border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex items-center justify-between gap-2">
        <span className="text-micro font-mono text-[var(--text-tertiary)]">
          mermaid · {t("previewDiagramZoomLabel")} {Math.round(zoom * 100)}%
        </span>
        <div className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="xs"
            leftIcon={<ZoomOut strokeWidth={1.75} />}
            onClick={() => setZoom((z) => Math.max(0.5, Number((z - 0.25).toFixed(2))))}
          >
            {t("previewZoomOut")}
          </Button>
          <Button
            variant="ghost"
            size="xs"
            leftIcon={<ZoomIn strokeWidth={1.75} />}
            onClick={() => setZoom((z) => Math.min(2, Number((z + 0.25).toFixed(2))))}
          >
            {t("previewZoomIn")}
          </Button>
        </div>
      </div>
      <div className="p-4 overflow-auto">
        {svg ? (
          <div
            style={{ width: `${Math.round(zoom * 100)}%`, minWidth: "100%" }}
            className="[&_svg]:w-full [&_svg]:h-auto"
            dangerouslySetInnerHTML={{ __html: svg }}
          />
        ) : (
          <pre className="text-code font-mono text-[var(--text-secondary)] whitespace-pre-wrap">
            {chart}
          </pre>
        )}
      </div>
    </div>
  );
}

type ShikiHighlight = { source: string; html: string; theme: string; lang: string };

function LazyShikiCodeBlock({
  lang,
  code,
  isDark,
  locale,
  streaming = false,
}: {
  lang: string;
  code: string;
  isDark: boolean;
  locale: Locale;
  /** Code still arriving: highlight completed lines only; the growing last line stays plain. */
  streaming?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const theme = isDark ? "github-dark" : "github-light";
  const source = streaming ? code.slice(0, Math.max(0, code.lastIndexOf("\n"))) : code;
  const cacheKey = `${theme}\u0000${lang}\u0000${source}`;
  const [highlight, setHighlight] = useState<ShikiHighlight | null>(() => {
    const html = cacheGet(shikiHtmlCache, cacheKey);
    return html === undefined ? null : { source, html, theme, lang };
  });
  const [copied, setCopied] = useState(false);
  const mountedRef = useRef(true);
  const lastHighlightAtRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!source) return;
    // Results may land out of order while lines stream in; never regress to a shorter prefix.
    const accept = (html: string) =>
      setHighlight((prev) =>
        prev &&
        prev.theme === theme &&
        prev.lang === lang &&
        prev.source.length > source.length &&
        prev.source.startsWith(source)
          ? prev
          : { source, html, theme, lang },
      );
    const cached = cacheGet(shikiHtmlCache, cacheKey);
    if (cached !== undefined) {
      accept(cached);
      return;
    }
    const run = () => {
      lastHighlightAtRef.current = performance.now();
      void highlightCodeWithShiki(source, lang, theme)
        .then((html) => {
          // Intermediate streaming prefixes are never requested again; keep them out of the LRU.
          if (!streaming) cacheSet(shikiHtmlCache, cacheKey, html);
          if (mountedRef.current) accept(html);
        })
        .catch(() => {});
    };
    if (!streaming) {
      run();
      return;
    }
    // Re-highlighting the whole prefix costs O(length): throttle by size so long code streams
    // stay within the frame budget. The trailing timer always highlights the newest prefix.
    const interval = Math.min(1000, 100 + source.length / 10);
    const wait = lastHighlightAtRef.current + interval - performance.now();
    if (wait <= 0) {
      run();
      return;
    }
    const timer = window.setTimeout(run, wait);
    return () => window.clearTimeout(timer);
  }, [cacheKey, source, lang, theme, streaming]);

  const handleCopy = () => {
    void navigator.clipboard?.writeText(code).catch(() => {});
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  const usable =
    highlight &&
    highlight.theme === theme &&
    highlight.lang === lang &&
    code.startsWith(highlight.source) &&
    (code.length === highlight.source.length || code[highlight.source.length] === "\n")
      ? highlight
      : null;
  const rest = usable ? code.slice(usable.source.length + 1) : code;

  return (
    <div
      data-testid="rich-shiki-block"
      className="my-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] overflow-hidden"
      style={{ background: "var(--code-block-bg)" }}
    >
      <div className="px-3 py-1.5 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2 bg-[var(--bg-surface-subtle)]">
        <span className="text-micro font-mono text-[var(--text-tertiary)]">{lang}</span>
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 text-micro text-[var(--text-secondary)] hover:text-[var(--text-primary)] cursor-pointer"
        >
          {copied ? (
            <Check className="w-3 h-3" strokeWidth={2} />
          ) : (
            <Copy className="w-3 h-3" strokeWidth={1.75} />
          )}
          {copied ? t("copied") : t("copy")}
        </button>
      </div>
      {usable ? (
        <div className="p-3 overflow-x-auto text-code [&_pre]:!bg-transparent [&_pre]:!m-0 [&_pre]:!p-0">
          <div dangerouslySetInnerHTML={{ __html: usable.html }} />
          {rest && (
            <pre className="text-[var(--text-primary)]" data-streaming-tail="">
              <code>{rest}</code>
            </pre>
          )}
        </div>
      ) : (
        <pre className="p-3 overflow-x-auto text-code text-[var(--text-primary)]">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

/** Drops the last whitespace-delimited token (linear scan; runs every streaming frame). */
function withoutTrailingToken(source: string): string {
  let end = source.length;
  while (end > 0 && !/\s/.test(source[end - 1])) end -= 1;
  return source.slice(0, end);
}

/**
 * Full rich-media streaming Markdown renderer (Spec 012 Task 3.1 + Spec 016 + Spec 016.1).
 * Renders ordinary Markdown through lightweight `MarkdownText` and dynamically imports KaTeX,
 * Mermaid, Shiki, and ECharts strictly on demand. Plain and rich content share one segment
 * structure so a fence that starts mid-stream never remounts the text above it.
 */
export function RichMarkdown({
  content,
  locale,
  appearance,
  compact = false,
  className,
  bridge = hostBridge,
  api = null,
  onPreviewAttachment,
  richBlocks = false,
  streaming = false,
}: RichMarkdownProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const isDark = useResolvedDark(appearance);
  const segments = useMemo(() => splitRichSegments(content), [content]);
  // Exclude URLs inside rich/code blocks from external favicon scanning (Spec 016 §3.1).
  const markdownSource = useMemo(
    () =>
      segments
        .filter((s): s is Extract<RichSegment, { kind: "markdown" }> => s.kind === "markdown")
        .map((s) => s.text)
        .join("\n"),
    [segments],
  );
  // While streaming, the trailing token may be a URL that is still arriving: only complete URLs
  // get chips, and the list keeps its identity until it really changes (no per-frame refetch).
  const urlsKey = useMemo(
    () =>
      extractUniquePublicUrls(
        streaming ? withoutTrailingToken(markdownSource) : markdownSource,
      ).join("\n"),
    [markdownSource, streaming],
  );
  const publicUrls = useMemo(() => (urlsKey ? urlsKey.split("\n") : []), [urlsKey]);

  const renderInlineMath = useCallback(
    (tex: string, key: string) => <LazyMath key={key} tex={tex} displayMode={false} />,
    [],
  );

  const hasRichSegment = segments.some((seg) => seg.kind !== "markdown");
  const spacing = hasRichSegment ? "space-y-2" : "space-y-1.5";
  const lastIndex = segments.length - 1;

  return (
    <div className={className ? `${spacing} ${className}` : spacing}>
      {segments.map((seg, idx) => {
        if (seg.kind === "math") {
          return (
            <LazyMath
              key={`math-${idx}`}
              tex={seg.tex}
              displayMode
              pending={streaming && !seg.closed}
            />
          );
        }
        if (seg.kind === "mermaid") {
          return (
            <LazyMermaidBlock
              key={`mermaid-${idx}`}
              chart={seg.chart}
              isDark={isDark}
              locale={locale}
              streaming={streaming && !seg.closed}
            />
          );
        }
        if (seg.kind === "rich") {
          if (!richBlocks) {
            return (
              <LazyShikiCodeBlock
                key={`rich-src-${idx}`}
                lang={seg.richKind === "html-preview" ? "html" : "json"}
                code={seg.code}
                isDark={isDark}
                locale={locale}
              />
            );
          }
          if (!seg.closed) {
            if (streaming) {
              return (
                <RichBlockSkeleton
                  key={`rich-skel-${idx}`}
                  kind={seg.richKind}
                  locale={locale}
                  title={seg.title}
                />
              );
            }
            return (
              <LazyShikiCodeBlock
                key={`rich-unclosed-${idx}`}
                lang={seg.richKind === "html-preview" ? "html" : "json"}
                code={seg.code}
                isDark={isDark}
                locale={locale}
              />
            );
          }
          const richSkeletonFallback = (kind: RichSkeletonKind, title?: string) => (
            <RichBlockSkeleton kind={kind} locale={locale} title={title} />
          );
          if (seg.richKind === "chart") {
            return (
              <Suspense key={`chart-${idx}`} fallback={richSkeletonFallback("chart")}>
                <LazyChartBlock source={seg.code} locale={locale} />
              </Suspense>
            );
          }
          if (seg.richKind === "datatable") {
            return (
              <Suspense key={`dt-${idx}`} fallback={richSkeletonFallback("datatable")}>
                <LazyDataTableBlock source={seg.code} locale={locale} />
              </Suspense>
            );
          }
          return (
            <Suspense key={`html-${idx}`} fallback={richSkeletonFallback("html-preview", seg.title)}>
              <LazyHtmlPreviewBlock
                html={seg.code}
                title={seg.title}
                locale={locale}
                api={api}
                bridge={bridge}
                onOpenFullscreen={onPreviewAttachment}
              />
            </Suspense>
          );
        }
        if (seg.kind === "code") {
          return (
            <LazyShikiCodeBlock
              key={`code-${idx}`}
              lang={seg.lang}
              code={seg.code}
              isDark={isDark}
              locale={locale}
              streaming={streaming && !seg.closed}
            />
          );
        }
        return (
          <MarkdownText
            key={`md-${idx}`}
            content={seg.text}
            compact={compact}
            copyLabel={t("copy")}
            copiedLabel={t("copied")}
            renderInlineMath={renderInlineMath}
            animate={streaming}
            streamTail={streaming && idx === lastIndex}
          />
        );
      })}
      <LinkFaviconChips urls={publicUrls} bridge={bridge} />
    </div>
  );
}
