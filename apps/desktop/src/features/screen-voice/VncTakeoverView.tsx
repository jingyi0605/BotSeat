import { useEffect, useRef, useState } from "react";
import { AlertTriangle, Hand, Monitor, ShieldCheck, Undo2 } from "lucide-react";
import { Badge, Banner, Button, Card, SegmentedControl, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { VncTicketSession } from "../../lib/types";

export interface VncTakeoverViewProps {
  api: WorkspaceApi | null;
  botId: string;
  botName: string;
  locale: Locale;
  enterprisePaused: boolean;
  compact?: boolean;
}

type ResolutionOption = "1280x800" | "1440x900" | "1920x1080";

interface MinimalRfbHandle {
  viewOnly: boolean;
  scaleViewport: boolean;
  resizeSession: boolean;
  disconnect(): void;
  addEventListener(type: string, listener: EventListener): void;
}

/**
 * One-time ticket VNC cloud desktop view supporting Observe -> Take Over -> Release.
 * Lazily code-splits `@novnc/novnc` via dynamic `import()` so initial bundle size
 * stays unaffected while live servers render a genuine RFB WebSocket canvas.
 */
export function VncTakeoverView({
  api,
  botId,
  botName,
  locale,
  enterprisePaused,
  compact = false,
}: VncTakeoverViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [session, setSession] = useState<VncTicketSession | null>(null);
  const [resolution, setResolution] = useState<ResolutionOption>("1440x900");
  const [busy, setBusy] = useState(false);
  const [rfbState, setRfbState] = useState<"idle" | "demo" | "connected" | "disconnected">("idle");

  const canvasHostRef = useRef<HTMLDivElement | null>(null);
  const rfbRef = useRef<MinimalRfbHandle | null>(null);

  const isControlling = session?.state === "controlling";
  const isDemoEndpoint = Boolean(session?.wsUrl.includes(".demo.local"));

  // Lazily mount `@novnc/novnc` RFB canvas for real non-demo WebSocket tickets
  useEffect(() => {
    rfbRef.current?.disconnect();
    rfbRef.current = null;

    if (!session) {
      setRfbState("idle");
      return;
    }

    if (isDemoEndpoint) {
      setRfbState("demo");
      return;
    }

    const hostEl = canvasHostRef.current;
    if (!hostEl) return;

    let cancelled = false;
    void import("@novnc/novnc")
      .then((mod) => {
        if (cancelled || !canvasHostRef.current) return;
        const RFBCtor = mod.default;
        const rfb = new RFBCtor(canvasHostRef.current, session.wsUrl);
        rfb.scaleViewport = true;
        rfb.resizeSession = true;
        rfb.viewOnly = session.state !== "controlling";
        rfb.addEventListener("connect", () => {
          if (!cancelled) setRfbState("connected");
        });
        rfb.addEventListener("disconnect", () => {
          if (!cancelled) setRfbState("disconnected");
        });
        rfbRef.current = rfb;
      })
      .catch(() => {
        if (!cancelled) setRfbState("disconnected");
      });

    return () => {
      cancelled = true;
      rfbRef.current?.disconnect();
      rfbRef.current = null;
    };
  }, [session?.ticketId, session?.wsUrl, isDemoEndpoint]);

  // Synchronize RFB interactive pointer/keyboard permission with observe/controlling state
  useEffect(() => {
    if (rfbRef.current) {
      rfbRef.current.viewOnly = !isControlling;
    }
  }, [isControlling]);

  const handleIssueTicket = async () => {
    if (!api || enterprisePaused) return;
    setBusy(true);
    try {
      const issued = await api.issueVncTicket(botId);
      setSession(issued);
      if (
        issued.resolution === "1280x800" ||
        issued.resolution === "1440x900" ||
        issued.resolution === "1920x1080"
      ) {
        setResolution(issued.resolution);
      }
    } finally {
      setBusy(false);
    }
  };

  const handleSwitchMode = async (mode: "take_over" | "release") => {
    if (!api || !session || enterprisePaused) return;
    setBusy(true);
    try {
      const next = await api.setVncControlMode(session.ticketId, mode);
      setSession(next);
    } finally {
      setBusy(false);
    }
  };

  const handleResolutionChange = async (nextRes: ResolutionOption) => {
    setResolution(nextRes);
    if (!api || enterprisePaused) return;
    await api.updateServerRuntime({ cloudDesktopResolution: nextRes }).catch(() => {});
    setSession((prev) => (prev ? { ...prev, resolution: nextRes } : prev));
  };

  return (
    <div
      className={compact ? "space-y-3" : "flex-1 min-h-0 overflow-y-auto p-5"}
      data-testid="vnc-takeover-panel"
    >
      <div className={compact ? "space-y-3" : "max-w-[920px] mx-auto space-y-4"}>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <Monitor className="w-4 h-4 text-[var(--accent-text)] shrink-0" strokeWidth={1.75} />
            <span className="text-h3 text-[var(--text-primary)] truncate">
              {t("vncTitle")} · {session?.botName || botName}
            </span>
          </div>
          {session && (
            <Badge tone={isControlling ? "warning" : "success"} dot pulse>
              {isControlling ? t("vncControllingMode") : t("vncObserveMode")}
            </Badge>
          )}
        </div>

        {rfbState === "disconnected" && session && (
          <Banner
            tone="danger"
            heading={t("vncStreamDisconnectedTitle")}
            icon={<AlertTriangle strokeWidth={1.75} />}
            action={
              <Button variant="secondary" size="xs" onClick={() => void handleIssueTicket()}>
                {t("retry")}
              </Button>
            }
          >
            {t("vncStreamDisconnectedDesc")}
          </Banner>
        )}

        {!session ? (
          <Card className="p-5 text-center space-y-3">
            <p className="text-body-sm text-[var(--text-secondary)]">{t("vncDisconnectedHint")}</p>
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={enterprisePaused}
              leftIcon={<ShieldCheck strokeWidth={1.75} />}
              onClick={() => void handleIssueTicket()}
            >
              {t("vncRequestTicketBtn")}
            </Button>
          </Card>
        ) : (
          <Card className="p-3.5 space-y-3">
            {/* Resolution switcher */}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-micro text-[var(--text-tertiary)]">
                {t("vncResolutionLabel")}
              </span>
              <SegmentedControl<ResolutionOption>
                ariaLabel={t("vncResolutionLabel")}
                size="xs"
                value={resolution}
                onChange={(val) => void handleResolutionChange(val)}
                options={[
                  { value: "1280x800", label: "1280×800" },
                  { value: "1440x900", label: "1440×900" },
                  { value: "1920x1080", label: "1920×1080" },
                ]}
              />
            </div>

            {/* Real `@novnc/novnc` RFB canvas host (or Demo preview surface) */}
            <div
              className={`rounded-[var(--radius-md)] border overflow-hidden transition-colors ${
                isControlling
                  ? "border-[var(--status-warning-fg)]"
                  : "border-[var(--border-subtle)]"
              }`}
              style={{ background: "var(--code-block-bg)" }}
            >
              <div className="px-3 py-1.5 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2 text-micro text-[var(--text-secondary)]">
                <span className="truncate font-mono">{session.activeAppTitle}</span>
                <span className="tabular-nums shrink-0">
                  {session.resolution} · {session.fps} fps · {session.latencyMs} ms
                </span>
              </div>

              {!isDemoEndpoint ? (
                <div
                  ref={canvasHostRef}
                  data-testid="vnc-rfb-canvas"
                  className={`${compact ? "h-[180px]" : "h-[360px]"} w-full bg-[var(--bg-canvas)] relative`}
                />
              ) : (
                <div
                  className={`${compact ? "h-[168px]" : "h-[320px]"} p-4 flex flex-col justify-between bg-[var(--bg-canvas)]`}
                >
                  <div className="flex items-center justify-between text-caption text-[var(--text-secondary)]">
                    <span className="font-mono">Ticket: {session.ticketId}</span>
                    <Badge tone={isControlling ? "warning" : "info"} size="sm">
                      {isControlling ? t("vncInteractiveModeBadge") : t("vncViewOnlyModeBadge")}
                    </Badge>
                  </div>

                  <div className="rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] p-3 text-body-sm text-[var(--text-primary)] space-y-1">
                    <div className="font-medium">{session.currentStepLabel}</div>
                    <div className="text-micro font-mono text-[var(--text-tertiary)] truncate">
                      WS: {session.wsUrl}
                    </div>
                  </div>

                  <div className="flex items-center justify-between text-micro text-[var(--text-tertiary)]">
                    <span>{t("vncCanvasDemoHint")}</span>
                    {busy && <Spinner size={12} />}
                  </div>
                </div>
              )}
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2">
              {isControlling ? (
                <Button
                  variant="primary"
                  size="sm"
                  loading={busy}
                  disabled={enterprisePaused}
                  leftIcon={<Undo2 strokeWidth={1.75} />}
                  onClick={() => void handleSwitchMode("release")}
                >
                  {t("vncReleaseBtn")}
                </Button>
              ) : (
                <Button
                  variant="primary"
                  size="sm"
                  loading={busy}
                  disabled={enterprisePaused}
                  leftIcon={<Hand strokeWidth={1.75} />}
                  onClick={() => void handleSwitchMode("take_over")}
                >
                  {t("vncTakeOverBtn")}
                </Button>
              )}

              <Button
                variant="ghost"
                size="xs"
                onClick={() => {
                  rfbRef.current?.disconnect();
                  setSession(null);
                }}
              >
                {t("close")}
              </Button>
            </div>
          </Card>
        )}
      </div>
    </div>
  );
}
