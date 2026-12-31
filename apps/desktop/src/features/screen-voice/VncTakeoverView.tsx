import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ClipboardCopy, ClipboardPaste, Hand, Maximize2, Minimize2, Monitor, Undo2 } from "lucide-react";
import { Badge, Button, IconButton, Spinner } from "../../components/ui";
import { Tooltip } from "../../components/ui/Tooltip";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { useEnterprisePolicy } from "../../stores/enterprise-policy";

export interface VncTakeoverViewProps {
  api: WorkspaceApi | null;
  botId: string;
  botName: string;
  locale: Locale;
  enterprisePaused: boolean;
  compact?: boolean;
}

/** Control lease held by the human viewer; bound to the VNC ticket so input is accepted. */
interface ControlGrant {
  controlId: string;
  generation: number;
}

type CanvasState =
  | "checking"
  | "notConfigured"
  | "unassigned"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "unavailable";

const SCREEN_BG = "#1b1d1f";

function newControlId(): string {
  return `human-${crypto.randomUUID()}`;
}

function toSocketUrl(base: string, path: string): string {
  const origin = base || window.location.origin;
  const url = new URL(path, origin.endsWith("/") ? origin : `${origin}/`);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  return url.toString();
}

/**
 * Live noVNC canvas. Each (re)connection issues a fresh single-use ticket; passing a
 * `grant` binds the ticket to the human control lease so the proxy forwards input.
 * Retries with backoff while mounted, so a short network blip never needs a manual action.
 */
function VncCanvas({
  api,
  botId,
  botName,
  grant,
  locale,
  onState,
}: {
  api: WorkspaceApi;
  botId: string;
  botName: string;
  grant: ControlGrant | null;
  locale: Locale;
  onState: (state: CanvasState, detail?: string) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const onStateRef = useRef(onState);
  onStateRef.current = onState;
  const [demo, setDemo] = useState(false);
  const controlId = grant?.controlId;
  const generation = grant?.generation;

  useEffect(() => {
    let stopped = false;
    let retryTimer: ReturnType<typeof setTimeout> | undefined;
    let handshakeTimer: ReturnType<typeof setTimeout> | undefined;
    let connection: { disconnect(): void } | null = null;
    let delay = 500;
    let established = false;

    const retry = () => {
      if (stopped || retryTimer) return;
      onStateRef.current(established ? "reconnecting" : "connecting");
      retryTimer = setTimeout(() => {
        retryTimer = undefined;
        void connect();
      }, delay);
      delay = Math.min(delay * 2, 5000);
    };

    const connect = async () => {
      try {
        const ticket = await api.issueVncTicket(
          botId,
          controlId !== undefined && generation !== undefined
            ? { controlId, generation }
            : undefined,
        );
        if (stopped) return;
        if (ticket.path.startsWith("/demo/")) {
          setDemo(true);
          onStateRef.current("connected");
          return;
        }
        setDemo(false);
        if (!established) onStateRef.current("connecting");
        const { default: RFB } = await import("@novnc/novnc");
        if (stopped || !hostRef.current) return;
        const url = toSocketUrl(api.getBaseUrl?.() ?? "", ticket.path);
        const rfb = new RFB(hostRef.current, url, {
          credentials: { password: ticket.password },
          wsProtocols: ticket.protocols,
        });
        connection = rfb;
        rfb.viewOnly = controlId === undefined;
        rfb.scaleViewport = true;
        rfb.resizeSession = false;
        rfb.focusOnClick = true;
        rfb.showDotCursor = false;
        rfb.background = SCREEN_BG;
        rfb.qualityLevel = 6;
        rfb.compressionLevel = 2;
        handshakeTimer = setTimeout(() => rfb.disconnect(), 12_000);
        rfb.addEventListener("connect", () => {
          if (stopped || connection !== rfb) return;
          clearTimeout(handshakeTimer);
          established = true;
          delay = 500;
          onStateRef.current("connected");
          if (controlId !== undefined) rfb.focus();
        });
        rfb.addEventListener("disconnect", () => {
          if (stopped || connection !== rfb) return;
          clearTimeout(handshakeTimer);
          connection = null;
          retry();
        });
      } catch (cause) {
        if (stopped) return;
        if (cause instanceof BotSeatApiError) {
          if (cause.code === "computer_not_configured") {
            onStateRef.current("notConfigured");
            return;
          }
          if (cause.code === "computer_not_assigned" || cause.code === "computer_not_found") {
            onStateRef.current("unassigned");
            return;
          }
        }
        const status =
          cause && typeof cause === "object" && "status" in cause
            ? (cause as { status?: number }).status
            : undefined;
        // The computer is offline or not provisioned for this bot: retrying cannot help.
        if (status === 401 || status === 403 || status === 404 || status === 503) {
          onStateRef.current(
            "unavailable",
            cause instanceof Error ? cause.message : undefined,
          );
          return;
        }
        retry();
      }
    };

    onStateRef.current("checking");
    void connect();
    return () => {
      stopped = true;
      clearTimeout(retryTimer);
      clearTimeout(handshakeTimer);
      connection?.disconnect();
    };
  }, [api, botId, controlId, generation]);

  if (demo) {
    return (
      <div
        className="absolute inset-0 flex flex-col items-center justify-center gap-2 text-center px-4"
        style={{ background: SCREEN_BG }}
        data-testid="vnc-demo-desktop"
      >
        <Monitor className="w-6 h-6 text-white/50" strokeWidth={1.5} />
        <span className="text-micro text-white/60">{t("vncDemoDesktop")}</span>
      </div>
    );
  }

  return (
    <div
      ref={hostRef}
      data-testid="vnc-rfb-canvas"
      className="absolute inset-0"
      style={{ background: SCREEN_BG }}
      role="application"
      aria-label={botName}
    />
  );
}

/**
 * Bot computer panel for the right inspector. Opens on a static screen placeholder so the
 * inspector slides in without a VNC handshake; clicking it starts the read-only live preview.
 * Clicking the live preview opens the full-window viewer, where the owner can take control
 * (bot pauses) or hand it back.
 */
export function VncTakeoverView({
  api,
  botId,
  botName,
  locale,
  enterprisePaused,
}: VncTakeoverViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const enterprisePolicy = useEnterprisePolicy();
  const [grant, setGrant] = useState<ControlGrant | null>(null);
  const [canvasState, setCanvasState] = useState<CanvasState>("checking");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [clipNotice, setClipNotice] = useState<string | null>(null);
  const [clipBusy, setClipBusy] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [attempt, setAttempt] = useState(0);
  // Keyed by bot so switching bots drops back to the placeholder in the same render,
  // before a stale `live` could mount a canvas (and request a ticket) for the new bot.
  const [liveBotId, setLiveBotId] = useState<string | null>(null);
  const live = liveBotId === botId;
  const grantRef = useRef<ControlGrant | null>(null);
  grantRef.current = grant;
  const controlIdRef = useRef(newControlId());
  /** Bumped whenever the bot changes, so late takeover responses can be recognised as stale. */
  const epochRef = useRef(0);

  const handleState = useCallback((state: CanvasState) => {
    setCanvasState(state);
  }, []);

  const release = useCallback(
    async (current: ControlGrant | null) => {
      if (!api || !current) return;
      await api
        .setScreenTakeover(botId, {
          active: false,
          controlId: current.controlId,
          generation: current.generation,
        })
        .catch(() => {
          /* The proxy re-checks the lease; a stale release is ignored server-side. */
        });
    },
    [api, botId],
  );

  // Closing the window also returns control (best effort; the page is going away).
  useEffect(() => {
    const onHide = () => void release(grantRef.current);
    window.addEventListener("pagehide", onHide);
    return () => window.removeEventListener("pagehide", onHide);
  }, [release]);

  // Leaving the full-screen viewer hands control back: the inline preview is
  // read-only and the bot must not stay paused with no visible way to resume it.
  const exitFullscreen = useCallback(() => {
    // A takeover still in flight must be released when it lands (see `changeControl`).
    epochRef.current += 1;
    setFullscreen(false);
    const current = grantRef.current;
    if (current) {
      setGrant(null);
      void release(current);
    }
  }, [release]);

  // Switching bots or closing the panel hands control back to the bot.
  useEffect(() => {
    controlIdRef.current = newControlId();
    epochRef.current += 1;
    setPending(false);
    setCanvasState("checking");
    setGrant(null);
    setError(null);
    setFullscreen(false);
    setLiveBotId(null);
    return () => {
      epochRef.current += 1;
      void release(grantRef.current);
    };
  }, [botId, release]);

  // Gated on `live` so a previous bot's result never shows before the reset effect runs.
  const missing = live && (canvasState === "notConfigured" || canvasState === "unassigned");
  useEffect(() => {
    if (!missing) return;
    setFullscreen(false);
    if (grant) {
      void release(grant);
      setGrant(null);
    }
  }, [missing, grant, release]);

  useEffect(() => {
    if (!fullscreen) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") exitFullscreen();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [fullscreen, exitFullscreen]);

  const copyFromBox = useCallback(async () => {
    if (!api?.screenClipboard || !grant || clipBusy) return;
    setClipBusy(true);
    setError(null);
    try {
      const res = await api.screenClipboard(botId, {
        operation: "copy",
        controlId: grant.controlId,
        generation: grant.generation,
      });
      if (res.text && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(res.text);
      }
      setClipNotice(t("vncCopiedNotice"));
      window.setTimeout(() => setClipNotice(null), 2200);
    } catch (err) {
      setError((err as Error)?.message || t("vncClipboardFailed"));
    } finally {
      setClipBusy(false);
    }
  }, [api, botId, clipBusy, grant, locale]);

  const pasteToBox = useCallback(
    async (explicitText?: string) => {
      if (!api?.screenClipboard || !grant || clipBusy) return;
      setClipBusy(true);
      setError(null);
      try {
        const text =
          explicitText ??
          (navigator.clipboard?.readText ? await navigator.clipboard.readText() : "");
        if (!text) return;
        await api.screenClipboard(botId, {
          operation: "paste",
          text,
          controlId: grant.controlId,
          generation: grant.generation,
        });
        setClipNotice(t("vncPastedNotice"));
        window.setTimeout(() => setClipNotice(null), 2500);
      } catch (err) {
        setError((err as Error)?.message || t("vncClipboardFailed"));
      } finally {
        setClipBusy(false);
      }
    },
    [api, botId, clipBusy, grant, locale],
  );

  // Sync local clipboard on paste events while holding fullscreen human control.
  useEffect(() => {
    if (!fullscreen || !grant || !api?.screenClipboard) return;
    const onPaste = (event: ClipboardEvent) => {
      const text = event.clipboardData?.getData("text/plain");
      if (text) {
        void pasteToBox(text);
      }
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [api, fullscreen, grant, pasteToBox]);

  if (missing) {
    return (
      <p role="status" className="text-center text-caption text-[var(--text-tertiary)]">
        {t(canvasState === "notConfigured" ? "vncNotConfigured" : "vncUnassigned")}
      </p>
    );
  }

  const controlling = grant !== null;
  const ready = canvasState === "connected";

  const changeControl = async () => {
    if (!api || enterprisePaused || pending) return;
    setPending(true);
    setError(null);
    const epoch = epochRef.current;
    try {
      if (grant) {
        // A failed release must not look like control was returned.
        await api.setScreenTakeover(botId, {
          active: false,
          controlId: grant.controlId,
          generation: grant.generation,
        });
        setGrant(null);
      } else {
        const controlId = controlIdRef.current;
        const result = await api.setScreenTakeover(botId, {
          active: true,
          controlId,
          force: true,
        });
        const taken = { controlId, generation: result.controlSession.generation };
        if (epochRef.current !== epoch) {
          // The bot changed (or the panel closed) while the request was in flight.
          void api
            .setScreenTakeover(botId, { active: false, ...taken })
            .catch(() => undefined);
          return;
        }
        setGrant(taken);
      }
    } catch (cause) {
      setError(cause instanceof Error && cause.message ? cause.message : t("vncTakeoverFailed"));
    } finally {
      setPending(false);
    }
  };

  const statusBadge = (
    <Badge
      tone={canvasState === "unavailable" ? "danger" : controlling ? "warning" : "success"}
      dot
      pulse={ready}
    >
      {canvasState === "unavailable"
        ? t("vncUnavailable")
        : controlling
          ? t("vncYouControl")
          : t("vncWatching")}
    </Badge>
  );

  const isPlaceholder = canvasState === "unavailable";

  const overlay =
    canvasState === "connected" ? null : isPlaceholder ? (
      <div
        role="button"
        tabIndex={0}
        data-testid="vnc-placeholder"
        aria-label={translateVars(locale, "vncCaption", { name: botName })}
        onClick={() => setAttempt((n) => n + 1)}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            setAttempt((n) => n + 1);
          }
        }}
        className="absolute inset-0 z-[2] flex items-center justify-center bg-[var(--bg-subtle)] text-[var(--text-tertiary)] cursor-pointer outline-none"
      >
        <Monitor className="w-6 h-6 opacity-75" strokeWidth={1.5} />
      </div>
    ) : (
      <div
        role="status"
        data-testid="vnc-loading-overlay"
        className="absolute inset-0 z-[2] flex flex-col items-center justify-center gap-2.5 px-4 text-center bg-[#1b1d1f]/85 text-white/70 pointer-events-none"
      >
        <Spinner size={18} />
        <span className="text-micro">
          {canvasState === "checking" && !fullscreen
            ? t("vncChecking")
            : canvasState === "reconnecting"
              ? t("vncReconnecting")
              : t("vncConnecting")}
        </span>
      </div>
    );

  const policyAllowView =
    enterprisePolicy?.computerAccess?.allowView !== false &&
    enterprisePolicy?.computerAccess?.allowVnc !== false;
  const policyAllowTakeover =
    enterprisePolicy?.computerAccess?.allowControl !== false &&
    enterprisePolicy?.computerAccess?.allowTakeover !== false;
  const policyAllowClipboardCopy =
    enterprisePolicy?.fileTransfer?.allowClipboardCopy !== false;
  const policyAllowClipboardPaste =
    enterprisePolicy?.fileTransfer?.allowClipboardPaste !== false;

  const controlButton = policyAllowTakeover ? (
    <Button
      variant={controlling ? "secondary" : "primary"}
      size="sm"
      loading={pending}
      disabled={enterprisePaused || (!controlling && !ready)}
      leftIcon={controlling ? <Undo2 strokeWidth={1.75} /> : <Hand strokeWidth={1.75} />}
      onClick={() => void changeControl()}
    >
      {controlling ? t("vncReleaseBtn") : t("vncTakeOverBtn")}
    </Button>
  ) : (
    <Badge tone="neutral">{t("policyVncReadOnlyTakeoverBlocked")}</Badge>
  );

  const canvas = api && live ? (
    <VncCanvas
      key={`${botId}:${attempt}`}
      api={api}
      botId={botId}
      botName={botName}
      grant={grant}
      locale={locale}
      onState={handleState}
    />
  ) : null;

  const openViewer = () => {
    if (!api || !policyAllowView) return;
    setLiveBotId(botId);
    setFullscreen(true);
  };

  const startLive = () => {
    if (api && policyAllowView) setLiveBotId(botId);
  };

  if (!policyAllowView) {
    return (
      <div className="flex flex-col gap-2" data-testid="vnc-takeover-panel">
        <div
          data-testid="vnc-policy-blocked"
          className="bs-vnc-preview flex items-center justify-center px-4 text-center text-micro text-[var(--text-tertiary)]"
        >
          {t("policyVncViewBlocked")}
        </div>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-2" data-testid="vnc-takeover-panel">
      <div
        data-testid="vnc-preview"
        className="bs-vnc-preview"
        data-controlling={controlling || undefined}
        data-placeholder={isPlaceholder || undefined}
        style={isPlaceholder || !live ? undefined : { background: SCREEN_BG }}
      >
        {fullscreen ? (
          <div className="absolute inset-0 grid place-items-center text-micro text-white/60">
            {t("vncInFullscreen")}
          </div>
        ) : !live ? (
          <div
            role="button"
            tabIndex={0}
            aria-label={t("vncLoadLive")}
            data-testid="vnc-load-live"
            className="bs-vnc-idle"
            onClick={startLive}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                startLive();
              }
            }}
          >
            <Monitor strokeWidth={1.5} />
            <span>{t("vncLoadLive")}</span>
          </div>
        ) : (
          <>
            {canvas}
            {api && ready && (
              // Takes the click before noVNC does: the inline preview is always read-only.
              <div
                role="button"
                tabIndex={0}
                aria-label={t("vncOpenViewer")}
                data-testid="vnc-preview-open"
                className="bs-vnc-preview-hit"
                onClick={openViewer}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    openViewer();
                  }
                }}
              >
                <span className="bs-vnc-preview-hint">
                  <Maximize2 strokeWidth={1.9} />
                  {t("vncOpenViewer")}
                </span>
              </div>
            )}
            {overlay}
            {controlling && (
              <span className="bs-vnc-preview-tag">
                <Hand strokeWidth={2} />
                {t("vncYouControl")}
              </span>
            )}
          </>
        )}
      </div>

      <p className="text-micro text-[var(--text-tertiary)] text-center truncate">
        {translateVars(locale, "vncCaption", { name: botName })}
      </p>

      {fullscreen &&
        createPortal(
          <div className="bs-vnc-viewer" data-testid="vnc-fullscreen">
            <header className="bs-vnc-viewer-bar" data-tauri-drag-region="">
              <div className="flex min-w-0 flex-1 items-center gap-2.5">
                <Monitor
                  className="w-4 h-4 shrink-0 text-[var(--text-secondary)]"
                  strokeWidth={1.75}
                />
                <div className="min-w-0">
                  <div className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                    {translateVars(locale, "vncCaption", { name: botName })}
                  </div>
                  <div className="hidden sm:block truncate text-micro text-[var(--text-tertiary)]">
                    {t("vncControlHint")}
                  </div>
                </div>
              </div>
              {clipNotice ? (
                <span className="hidden md:inline max-w-[200px] truncate text-micro text-emerald-600 dark:text-emerald-400">
                  {clipNotice}
                </span>
              ) : null}
              {statusBadge}
              {controlling && api?.screenClipboard ? (
                <>
                  {policyAllowClipboardCopy ? (
                    <Tooltip content={t("vncCopyFromBox")}>
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={clipBusy}
                        leftIcon={<ClipboardCopy strokeWidth={1.75} />}
                        onClick={() => void copyFromBox()}
                      >
                        <span className="hidden md:inline">{t("vncCopyFromBox")}</span>
                      </Button>
                    </Tooltip>
                  ) : null}
                  {policyAllowClipboardPaste ? (
                    <Tooltip content={t("vncPasteToBox")}>
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={clipBusy}
                        leftIcon={<ClipboardPaste strokeWidth={1.75} />}
                        onClick={() => void pasteToBox()}
                      >
                        <span className="hidden md:inline">{t("vncPasteToBox")}</span>
                      </Button>
                    </Tooltip>
                  ) : null}
                </>
              ) : null}
              {controlButton}
              <Tooltip content={t("vncExitFullscreen")}>
                <IconButton
                  label={t("vncExitFullscreen")}
                  size="sm"
                  nativeTitle={false}
                  onClick={exitFullscreen}
                >
                  <Minimize2 strokeWidth={1.75} />
                </IconButton>
              </Tooltip>
            </header>
            {error && (
              <p role="alert" className="bs-vnc-viewer-error">
                {error}
              </p>
            )}
            <main className="relative flex min-h-0 flex-1 items-center justify-center p-3 sm:p-5 [container-type:size]">
              <div
                className="bs-vnc-viewer-screen"
                data-controlling={controlling || undefined}
                style={{ width: "min(100cqw, 160cqh)", background: SCREEN_BG }}
              >
                {canvas}
                {overlay}
              </div>
            </main>
          </div>,
          document.body,
        )}
    </div>
  );
}
