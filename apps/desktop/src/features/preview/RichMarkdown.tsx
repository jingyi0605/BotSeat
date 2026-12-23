import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { Check, Copy, ExternalLink, Globe, ZoomIn, ZoomOut } from "lucide-react";
import { Button, MarkdownText } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { AppearanceMode, Locale } from "../../lib/theme";
import type { PreviewDocumentTarget } from "../../lib/types";
import type { RichSkeletonKind } from "../rich/RichBlockSkeleton";

const LazyRichBlockSkeleton = lazy(() =>
  import("../rich/RichBlockSkeleton").then((m) => ({ default: m.RichBlockSkeleton })),
);
const LazyChartBlock = lazy(() =>
  import("../rich/ChartBlock").then((m) => ({ default: m.ChartBlock })),
);
const LazyDataTableBlock = lazy(() =>
  import("../rich/DataTableBlock").then((m) => ({ default: m.DataTableBlock })),
);
const LazyHtmlPreviewBlock = lazy(() =>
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
  /** Only assistant messages and streaming previews enable rich block rendering (default: false). */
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
  | { kind: "math"; tex: string }
  | { kind: "mermaid"; chart: string; closed: boolean }
  | { kind: "code"; lang: string; code: string; closed: boolean }
  | { kind: "rich"; richKind: RichSkeletonKind; code: string; closed: boolean };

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

function isClosingFence(line: string, char: string, minLen: number): boolean {
  const m = line.match(/^ {0,3}(`{3,}|~{3,})[ \t]*$/);
  if (!m) return false;
  const fence = m[1]!;
  return fence[0] === char && fence.length >= minLen;
}

// Serialize Mermaid `initialize` + `render` calls globally to avoid theme races
let mermaidRenderChain: Promise<unknown> = Promise.resolve();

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
        segments.push({ kind: "math", tex: inner });
        i += 1;
        continue;
      }
      const texLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i]!.trim().startsWith(closeDelim)) {
        texLines.push(lines[i]!);
        i += 1;
      }
      if (i < lines.length) i += 1;
      segments.push({ kind: "math", tex: texLines.join("\n").trim() });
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
        segments.push({
          kind: "rich",
          richKind: lang as RichSkeletonKind,
          code: buf.join("\n"),
          closed,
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

function LazyMath({ tex, displayMode }: { tex: string; displayMode: boolean }) {
  const [renderedHtml, setRenderedHtml] = useState<string | null>(null);

  useEffect(() => {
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
        setRenderedHtml(html);
      })
      .catch(() => {
        if (!cancelled) setRenderedHtml(null);
      });
    return () => {
      cancelled = true;
    };
  }, [tex, displayMode]);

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
      {renderedHtml ? (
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
}: {
  chart: string;
  isDark: boolean;
  locale: Locale;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [svg, setSvg] = useState<string | null>(null);
  const [zoom, setZoom] = useState(1);

  useEffect(() => {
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
            if (!cancelled) setSvg(out.svg);
          } catch {
            if (!cancelled) setSvg(null);
          } finally {
            document.getElementById(`d${id}`)?.remove();
            document.getElementById(id)?.remove();
          }
        })
        .catch(() => {
          if (!cancelled) setSvg(null);
        });
    }, 180);

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [chart, isDark]);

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

function LazyShikiCodeBlock({
  lang,
  code,
  isDark,
  locale,
}: {
  lang: string;
  code: string;
  isDark: boolean;
  locale: Locale;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [highlightedHtml, setHighlightedHtml] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void import("shiki/bundle/web")
      .then(async (shiki) => {
        if (cancelled) return;
        const theme = isDark ? "github-dark" : "github-light";
        const supported = new Set(Object.keys(shiki.bundledLanguages));
        const resolvedLang = supported.has(lang) ? lang : "text";
        const html = await shiki.codeToHtml(code, {
          lang: resolvedLang,
          theme,
        });
        if (!cancelled) setHighlightedHtml(html);
      })
      .catch(() => {
        if (!cancelled) setHighlightedHtml(null);
      });
    return () => {
      cancelled = true;
    };
  }, [lang, code, isDark]);

  const handleCopy = () => {
    void navigator.clipboard?.writeText(code).catch(() => {});
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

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
      {highlightedHtml ? (
        <div
          className="p-3 overflow-x-auto text-code [&_pre]:!bg-transparent [&_pre]:!m-0 [&_pre]:!p-0"
          dangerouslySetInnerHTML={{ __html: highlightedHtml }}
        />
      ) : (
        <pre className="p-3 overflow-x-auto text-code text-[var(--text-primary)]">
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}

/**
 * Full rich-media streaming Markdown renderer (Spec 012 Task 3.1 + Spec 016).
 * Fast-paths ordinary Markdown directly to lightweight `MarkdownText`,
 * and dynamically imports KaTeX, Mermaid, Shiki, and ECharts strictly on demand.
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
  const publicUrls = useMemo(() => {
    const mdText = segments
      .filter((s): s is Extract<RichSegment, { kind: "markdown" }> => s.kind === "markdown")
      .map((s) => s.text)
      .join("\n");
    return extractUniquePublicUrls(mdText);
  }, [segments]);

  const renderInlineMath = (tex: string, key: string) => (
    <LazyMath key={key} tex={tex} displayMode={false} />
  );

  const hasRichSegment = segments.some((seg) => seg.kind !== "markdown");
  if (!hasRichSegment) {
    return (
      <div className={className ? `space-y-1.5 ${className}` : "space-y-1.5"}>
        <MarkdownText
          content={content}
          compact={compact}
          copyLabel={t("copy")}
          copiedLabel={t("copied")}
          renderInlineMath={renderInlineMath}
        />
        <LinkFaviconChips urls={publicUrls} bridge={bridge} />
      </div>
    );
  }

  return (
    <div className={className ? `space-y-2 ${className}` : "space-y-2"}>
      {segments.map((seg, idx) => {
        if (seg.kind === "math") {
          return <LazyMath key={`math-${idx}`} tex={seg.tex} displayMode />;
        }
        if (seg.kind === "mermaid") {
          return (
            <LazyMermaidBlock
              key={`mermaid-${idx}`}
              chart={seg.chart}
              isDark={isDark}
              locale={locale}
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
                <Suspense
                  key={`rich-skel-${idx}`}
                  fallback={
                    <div
                      className="bs-rich-skeleton"
                      role="status"
                      aria-live="polite"
                      data-testid="rich-block-skeleton"
                      data-block-kind={seg.richKind}
                    />
                  }
                >
                  <LazyRichBlockSkeleton kind={seg.richKind} locale={locale} />
                </Suspense>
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
          const richSkeletonFallback = (kind: RichSkeletonKind) => (
            <Suspense
              fallback={
                <div
                  className="bs-rich-skeleton"
                  role="status"
                  aria-live="polite"
                  data-testid="rich-block-skeleton"
                  data-block-kind={kind}
                />
              }
            >
              <LazyRichBlockSkeleton kind={kind} locale={locale} />
            </Suspense>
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
            <Suspense key={`html-${idx}`} fallback={richSkeletonFallback("html-preview")}>
              <LazyHtmlPreviewBlock
                html={seg.code}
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
          />
        );
      })}
      <LinkFaviconChips urls={publicUrls} bridge={bridge} />
    </div>
  );
}
