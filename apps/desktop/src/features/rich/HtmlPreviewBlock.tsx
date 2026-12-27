import * as React from "react";
import {
  AlertCircle,
  Check,
  Code2,
  Copy,
  ExternalLink,
  FolderPlus,
  Loader2,
  Maximize2,
  ChevronDown,
  ChevronUp,
} from "lucide-react";
import { translateRich } from "../../i18n/rich";
import type { WorkspaceApi } from "../../lib/api-client";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { PreviewDocumentTarget } from "../../lib/types";
import { observeThemeChanges } from "./echartsTheme";
import { RichBlockErrorBoundary } from "./RichBlockErrorBoundary";
import "./rich-content.css";

const MIN_FRAME_HEIGHT = 80;
const COLLAPSED_MAX_HEIGHT = 480;
const EXPANDED_MAX_HEIGHT = 4000;
const SHELL_READY_TIMEOUT_MS = 4500;

export interface HtmlPreviewBlockProps {
  html: string;
  locale: Locale;
  api?: WorkspaceApi | null;
  bridge?: HostBridge;
  /** Render inside AttachmentPreviewModal fullscreen view (no collapse cap, hides fullscreen button). */
  fullscreen?: boolean;
  onOpenFullscreen?: (doc: PreviewDocumentTarget) => void;
}

export function isAllowedHttpUrl(raw: unknown): raw is string {
  if (typeof raw !== "string") return false;
  try {
    const parsed = new URL(raw);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

export function clampFrameHeight(value: unknown): number | null {
  if (typeof value !== "number" || !Number.isFinite(value)) return null;
  return Math.max(MIN_FRAME_HEIGHT, Math.min(EXPANDED_MAX_HEIGHT, Math.ceil(value)));
}

function buildThemeCssVars(): string {
  if (typeof window === "undefined" || typeof document === "undefined") return "";
  const styles = window.getComputedStyle(document.documentElement);
  const vars = [
    "--accent",
    "--text-primary",
    "--text-secondary",
    "--bg-surface-card",
    "--bg-canvas",
    "--border-hairline",
    "--status-success-fg",
    "--status-warning-fg",
    "--status-danger-fg",
    "--status-info-fg",
  ];
  return vars
    .map((name) => {
      const val = styles.getPropertyValue(name).trim();
      return val ? `${name}:${val};` : "";
    })
    .filter(Boolean)
    .join("");
}

function resolveShellUrl(api?: WorkspaceApi | null): string {
  const base = api?.getBaseUrl?.()?.trim();
  if (base) {
    return `${base.replace(/\/+$/, "")}/api/v0/html-shell`;
  }
  if (typeof window !== "undefined" && /^https?:$/i.test(window.location.protocol)) {
    return `${window.location.origin}/api/v0/html-shell`;
  }
  return "/api/v0/html-shell";
}

function formatTimestampForFilename(): string {
  const now = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
}

export const HtmlPreviewBlock: React.FC<HtmlPreviewBlockProps> = (props) => (
  <RichBlockErrorBoundary
    fallback={
      <div className="bs-rich-fallback" data-testid="html-source-view">
        <div className="bs-rich-fallback-header">
          <span>{translateRich(props.locale, "richHtmlShellUnavailable")}</span>
        </div>
        <pre className="bs-rich-fallback-code">
          <code>{props.html}</code>
        </pre>
      </div>
    }
  >
    <HtmlPreviewBlockInner {...props} />
  </RichBlockErrorBoundary>
);

const HtmlPreviewBlockInner: React.FC<HtmlPreviewBlockProps> = ({
  html,
  locale,
  api,
  bridge = hostBridge,
  fullscreen = false,
  onOpenFullscreen,
}) => {
  const iframeRef = React.useRef<HTMLIFrameElement | null>(null);
  const [shellReady, setShellReady] = React.useState(false);
  const [shellUnavailable, setShellUnavailable] = React.useState(false);
  const [contentHeight, setContentHeight] = React.useState(220);
  const [expanded, setExpanded] = React.useState(fullscreen);
  const [showSource, setShowSource] = React.useState(false);
  const [copied, setCopied] = React.useState(false);
  const [pendingLink, setPendingLink] = React.useState<string | null>(null);
  const [saveState, setSaveState] = React.useState<"idle" | "saving" | "saved" | "error">("idle");

  const shellUrl = React.useMemo(() => resolveShellUrl(api), [api]);

  const sendHtmlToShell = React.useCallback(() => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    win.postMessage(
      {
        type: "bs-html",
        html,
        themeCss: buildThemeCssVars(),
      },
      "*",
    );
  }, [html]);

  // Listen strictly to messages originating from this component's shell iframe.
  React.useEffect(() => {
    if (showSource || shellUnavailable) return;

    const readyTimer = window.setTimeout(() => {
      setShellUnavailable((prev) => (shellReady ? prev : true));
    }, SHELL_READY_TIMEOUT_MS);

    const handleMessage = (event: MessageEvent) => {
      const iframeWin = iframeRef.current?.contentWindow;
      if (!iframeWin || event.source !== iframeWin) return;
      const data = event.data;
      if (!data || typeof data !== "object") return;
      const msg = data as { type?: unknown; height?: unknown; url?: unknown };

      if (msg.type === "bs-ready") {
        window.clearTimeout(readyTimer);
        setShellReady(true);
        setShellUnavailable(false);
        sendHtmlToShell();
      } else if (msg.type === "bs-height") {
        const clamped = clampFrameHeight(msg.height);
        if (clamped !== null) {
          setContentHeight(clamped);
        }
      } else if (msg.type === "bs-link" && isAllowedHttpUrl(msg.url)) {
        // Never auto-open external links: surface host confirmation bar.
        setPendingLink(msg.url);
      }
    };

    window.addEventListener("message", handleMessage);
    return () => {
      window.clearTimeout(readyTimer);
      window.removeEventListener("message", handleMessage);
    };
  }, [sendHtmlToShell, shellReady, shellUnavailable, showSource]);

  // Re-push HTML when source or theme/accent updates after shell is ready.
  React.useEffect(() => {
    if (!shellReady || showSource || shellUnavailable) return;
    sendHtmlToShell();
    return observeThemeChanges(() => {
      sendHtmlToShell();
    });
  }, [shellReady, showSource, shellUnavailable, sendHtmlToShell]);

  const handleCopy = () => {
    void navigator.clipboard?.writeText(html).catch(() => {});
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  };

  const handleSaveToLibrary = async () => {
    if (!api?.saveHtmlToLibrary || saveState === "saving") return;
    setSaveState("saving");
    try {
      const fileName = `preview-${formatTimestampForFilename()}.html`;
      await api.saveHtmlToLibrary(fileName, html);
      setSaveState("saved");
      window.setTimeout(() => setSaveState("idle"), 2500);
    } catch {
      setSaveState("error");
      window.setTimeout(() => setSaveState("idle"), 3000);
    }
  };

  const handleOpenFullscreen = () => {
    if (!onOpenFullscreen) return;
    onOpenFullscreen({
      id: `html-preview-${Date.now()}`,
      name: `preview-${formatTimestampForFilename()}.html`,
      mimeType: "text/html",
      htmlSource: html,
      textContent: html,
    });
  };

  const handleConfirmExternalLink = () => {
    if (!pendingLink || !isAllowedHttpUrl(pendingLink)) return;
    const url = pendingLink;
    setPendingLink(null);
    void bridge.openExternalUrl?.(url);
  };

  const needsExpandToggle = !fullscreen && contentHeight > COLLAPSED_MAX_HEIGHT;
  const visibleHeight = fullscreen
    ? Math.max(420, Math.min(EXPANDED_MAX_HEIGHT, contentHeight))
    : expanded
      ? Math.min(EXPANDED_MAX_HEIGHT, contentHeight)
      : Math.min(COLLAPSED_MAX_HEIGHT, contentHeight);

  const pendingHost = React.useMemo(() => {
    if (!pendingLink) return "";
    try {
      return new URL(pendingLink).host;
    } catch {
      return pendingLink;
    }
  }, [pendingLink]);

  const expandLabel = expanded
    ? translateRich(locale, "richHtmlCollapse")
    : translateRich(locale, "richHtmlExpand");
  const fullscreenLabel = translateRich(locale, "richHtmlFullscreen");
  const saveLabel =
    saveState === "saving"
      ? translateRich(locale, "richHtmlSaving")
      : saveState === "saved"
        ? translateRich(locale, "richHtmlSaved")
        : saveState === "error"
          ? translateRich(locale, "richHtmlSaveFailed")
          : translateRich(locale, "richHtmlSaveToLibrary");
  const sourceLabel = showSource
    ? translateRich(locale, "richHideSource")
    : translateRich(locale, "richViewSource");
  const copyLabel = copied
    ? translateRich(locale, "richCopied")
    : translateRich(locale, "richCopySource");

  return (
    <section
      className="bs-rich-card bs-html-card"
      data-testid="rich-html-preview-block"
      data-fullscreen={fullscreen ? "true" : undefined}
      aria-label={translateRich(locale, "richHtmlTitle")}
    >
      <div className="bs-html-toolbar" role="toolbar" aria-label={translateRich(locale, "richHtmlTitle")}>
        <div className="bs-html-toolbar-actions">
          {needsExpandToggle && !showSource && !shellUnavailable && (
            <button
              type="button"
              className="bs-html-tool-btn"
              title={expandLabel}
              aria-label={expandLabel}
              aria-expanded={expanded}
              onClick={() => setExpanded((v) => !v)}
              data-testid="html-toggle-expand-btn"
            >
              {expanded ? (
                <ChevronUp strokeWidth={1.75} />
              ) : (
                <ChevronDown strokeWidth={1.75} />
              )}
            </button>
          )}
          {!fullscreen && onOpenFullscreen && (
            <button
              type="button"
              className="bs-html-tool-btn"
              title={fullscreenLabel}
              aria-label={fullscreenLabel}
              onClick={handleOpenFullscreen}
              data-testid="html-fullscreen-btn"
            >
              <Maximize2 strokeWidth={1.75} />
            </button>
          )}
          {api?.saveHtmlToLibrary && (
            <button
              type="button"
              className="bs-html-tool-btn"
              title={saveLabel}
              aria-label={saveLabel}
              disabled={saveState === "saving"}
              data-state={saveState}
              onClick={() => void handleSaveToLibrary()}
              data-testid="html-save-to-library-btn"
            >
              {saveState === "saving" ? (
                <Loader2 className="animate-spin" strokeWidth={1.75} />
              ) : saveState === "saved" ? (
                <Check strokeWidth={2} />
              ) : saveState === "error" ? (
                <AlertCircle strokeWidth={1.75} />
              ) : (
                <FolderPlus strokeWidth={1.75} />
              )}
            </button>
          )}
          {(showSource || shellUnavailable) && (
            <button
              type="button"
              className="bs-html-tool-btn"
              title={copyLabel}
              aria-label={copyLabel}
              data-copied={copied ? "true" : undefined}
              onClick={handleCopy}
              data-testid="html-copy-source-btn"
            >
              {copied ? <Check strokeWidth={2} /> : <Copy strokeWidth={1.75} />}
            </button>
          )}
          <button
            type="button"
            className="bs-html-tool-btn"
            title={sourceLabel}
            aria-label={sourceLabel}
            aria-pressed={showSource}
            data-active={showSource ? "true" : undefined}
            onClick={() => {
              const nextShowSource = !showSource;
              if (!nextShowSource) {
                // Reset shell handshake state before remounting the iframe.
                setShellReady(false);
                setShellUnavailable(false);
              }
              setShowSource(nextShowSource);
            }}
            data-testid="html-toggle-source-btn"
          >
            <Code2 strokeWidth={1.75} />
          </button>
        </div>
      </div>

      {showSource || shellUnavailable ? (
        <div className="bs-html-source-pane" data-testid="html-source-view">
          {shellUnavailable && !showSource && (
            <div className="bs-rich-fallback-header">
              <span>{translateRich(locale, "richHtmlShellUnavailable")}</span>
            </div>
          )}
          <pre className="bs-rich-fallback-code">
            <code>{html}</code>
          </pre>
        </div>
      ) : (
        <div
          className="bs-html-frame-wrap"
          data-collapsed={needsExpandToggle && !expanded ? "true" : undefined}
          style={{
            height: `${visibleHeight}px`,
            overflowY: contentHeight >= EXPANDED_MAX_HEIGHT || (expanded && contentHeight > EXPANDED_MAX_HEIGHT) ? "auto" : "hidden",
          }}
        >
          <iframe
            ref={iframeRef}
            src={shellUrl}
            sandbox="allow-scripts"
            title={translateRich(locale, "richHtmlTitle")}
            className="bs-html-iframe"
            style={{ height: `${Math.max(visibleHeight, contentHeight)}px` }}
            data-testid="html-preview-iframe"
          />
        </div>
      )}

      {pendingLink && (
        <div
          className="bs-html-link-bar"
          role="alert"
          data-testid="html-external-link-bar"
        >
          <div className="bs-html-link-info">
            <ExternalLink className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
            <span className="truncate">
              {translateRich(locale, "richHtmlLinkPrompt")}: <strong>{pendingHost}</strong>
            </span>
          </div>
          <div className="bs-html-link-actions">
            <button
              type="button"
              className="bs-html-link-open-btn"
              onClick={handleConfirmExternalLink}
              data-testid="html-external-link-confirm"
            >
              {translateRich(locale, "richHtmlLinkOpen")}
            </button>
            <button
              type="button"
              className="bs-html-link-dismiss-btn"
              onClick={() => setPendingLink(null)}
              data-testid="html-external-link-dismiss"
            >
              {translateRich(locale, "richHtmlLinkDismiss")}
            </button>
          </div>
        </div>
      )}
    </section>
  );
};
