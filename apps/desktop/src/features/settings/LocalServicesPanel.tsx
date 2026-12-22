import { useEffect, useRef, useState } from "react";
import {
  FileText,
  Play,
  RefreshCw,
  RotateCcw,
  Server,
  ShieldAlert,
  Square,
  Trash2,
} from "lucide-react";
import { Badge, Banner, Button, Card, Modal, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  hostBridge,
  type DesktopAutostartStatusView,
  type HostBridge,
  type LocalDeployStatusView,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { ContainerLogsDialog } from "./ContainerLogsDialog";
import { ProxySection } from "./ProxySection";
import { ResourcesSection } from "./ResourcesSection";

export interface LocalServicesPanelProps {
  serverUrl: string;
  isEnterprise: boolean;
  locale: Locale;
  initialPanel?: string | null;
  bridge?: HostBridge;
}

interface ContainerMetricItem {
  service: string;
  state: string;
  health?: string | null;
  cpuPercent?: number | null;
  memoryUsageBytes?: number | null;
  memoryLimitBytes?: number | null;
}

export function isLoopbackServerUrl(rawUrl: string): boolean {
  try {
    const parsed = new URL(rawUrl.trim());
    const h = parsed.hostname.toLowerCase();
    return h === "127.0.0.1" || h === "localhost" || h === "::1" || h === "[::1]";
  } catch {
    return false;
  }
}

function formatBytesShort(bytes?: number | null): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "-";
  const mb = bytes / (1024 * 1024);
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GiB`;
  return `${Math.round(mb)} MiB`;
}

export function LocalServicesPanel({
  serverUrl,
  isEnterprise,
  locale,
  initialPanel = null,
  bridge = hostBridge,
}: LocalServicesPanelProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [deployStatus, setDeployStatus] = useState<LocalDeployStatusView | null>(null);
  const [stackState, setStackState] = useState<string>("unknown");
  const [containers, setContainers] = useState<ContainerMetricItem[]>([]);
  const [totalDiskBytes, setTotalDiskBytes] = useState<number | null>(null);
  const [expectedServices, setExpectedServices] = useState<string[]>([]);
  const [autostart, setAutostart] = useState(false);
  const [autostartSupported, setAutostartSupported] = useState(true);
  const [desktopAutostart, setDesktopAutostart] = useState<DesktopAutostartStatusView>({
    enabled: false,
    minimizedToTray: false,
    supported: false,
  });
  const [stopOnQuit, setStopOnQuit] = useState(false);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [diagText, setDiagText] = useState<string | null>(null);
  const [purgeConfirmOpen, setPurgeConfirmOpen] = useState(false);
  const [logsService, setLogsService] = useState<string | null>(
    initialPanel === "logs" ? "worker" : null,
  );
  const refreshInFlightRef = useRef(false);

  const isLocalLoopback = isLoopbackServerUrl(serverUrl);

  const refreshAll = async () => {
    if (refreshInFlightRef.current) return;
    refreshInFlightRef.current = true;
    setError(null);
    try {
      const [st, bgPrefs, deskAuto] = await Promise.all([
        bridge.localDeployStatus?.().catch(() => null) ?? Promise.resolve(null),
        bridge.backgroundPrefsGet?.().catch(() => null) ?? Promise.resolve(null),
        bridge.desktopAutostartGet?.().catch(() => null) ?? Promise.resolve(null),
      ]);
      if (st) setDeployStatus(st);
      if (bgPrefs) setStopOnQuit(bgPrefs.stopServiceOnQuit);
      if (deskAuto) setDesktopAutostart(deskAuto);

      if (isLocalLoopback) {
        const [statusRes, ctrsRes, autoRes] = await Promise.all([
          bridge.localServerStatus?.(serverUrl).catch(() => null) ?? Promise.resolve(null),
          bridge.localServerContainers?.(serverUrl).catch(() => null) ?? Promise.resolve(null),
          bridge.localServerAutostartGet?.(serverUrl).catch(() => null) ?? Promise.resolve(null),
        ]);

        if (statusRes?.ok && statusRes.json) {
          const stack = statusRes.json.stack as Record<string, unknown> | undefined;
          if (stack && typeof stack.state === "string") {
            setStackState(stack.state);
          }
          if (stack && Array.isArray(stack.expectedServices)) {
            setExpectedServices(stack.expectedServices.map(String));
          }
        }
        if (ctrsRes?.ok && ctrsRes.json) {
          if (Array.isArray(ctrsRes.json.containers)) {
            setContainers(ctrsRes.json.containers as ContainerMetricItem[]);
          }
          if (typeof ctrsRes.json.totalDiskUsageBytes === "number") {
            setTotalDiskBytes(ctrsRes.json.totalDiskUsageBytes);
          }
        }
        if (autoRes?.ok && autoRes.json) {
          if (typeof autoRes.json.enabled === "boolean") setAutostart(autoRes.json.enabled);
          if (typeof autoRes.json.serviceSupported === "boolean") {
            setAutostartSupported(autoRes.json.serviceSupported);
          }
        }
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      refreshInFlightRef.current = false;
    }
  };

  // Visibility-aware polling (10s when visible, paused when tab/window is hidden)
  useEffect(() => {
    void refreshAll();
    if (!isLocalLoopback) return;
    const timer = window.setInterval(() => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void refreshAll();
    }, 10_000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge, serverUrl, isLocalLoopback]);

  const runLifecycle = async (action: "start" | "stop" | "restart") => {
    if (!bridge.localServerLifecycle) return;
    setBusy(true);
    setError(null);
    setFeedback(null);
    try {
      const res = await bridge.localServerLifecycle(serverUrl, action);
      if (!res.ok) {
        setError(res.stderr || res.stdout || t("error"));
      } else {
        setFeedback(t("localServicesActionDone"));
      }
      await refreshAll();
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  const runSingleRestart = async (service: string) => {
    if (!bridge.localServerRestartService) return;
    setBusy(true);
    setError(null);
    setFeedback(null);
    try {
      const res = await bridge.localServerRestartService(serverUrl, service, isEnterprise);
      if (!res.ok) {
        setError(res.stderr || res.stdout || t("error"));
      } else {
        setFeedback(t("localServicesActionDone"));
      }
      await refreshAll();
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleExportDiagnostics = async () => {
    if (!bridge.localServerExportDiagnostics) return;
    setBusy(true);
    setError(null);
    try {
      const text = await bridge.localServerExportDiagnostics(serverUrl);
      setDiagText(text);
      void navigator.clipboard?.writeText(text).catch(() => {});
      setFeedback(t("localServicesDiagCopied"));
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleUninstall = async (purge: boolean) => {
    if (!bridge.localServerUninstall) return;
    setPurgeConfirmOpen(false);
    setBusy(true);
    setError(null);
    setFeedback(null);
    try {
      const res = await bridge.localServerUninstall(serverUrl, purge);
      if (!res.ok) {
        setError(res.stderr || res.stdout || t("error"));
      } else {
        setFeedback(t("localServicesActionDone"));
        await refreshAll();
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(false);
    }
  };

  if (!isLocalLoopback) {
    return (
      <Card className="p-4" data-testid="local-services-nonlocal">
        <div className="flex items-center gap-2 text-body-sm text-[var(--text-secondary)]">
          <Server className="w-4 h-4 shrink-0" strokeWidth={1.75} />
          <span>{t("localServicesNotLocalHint")}</span>
        </div>
      </Card>
    );
  }

  // Derive visible services from actual CLI status/containers (falling back to expectedCoreServices);
  // Enterprise space strictly excludes `voice-local` even if reported.
  const baseServices =
    containers.length > 0
      ? containers.map((c) => c.service)
      : expectedServices.length > 0
        ? expectedServices
        : [...(deployStatus?.expectedCoreServices ?? ["worker", "computer"]), "caddy"];

  const serviceRows = Array.from(new Set(baseServices)).filter(
    (svc) => !(isEnterprise && svc === "voice-local"),
  );
  const metricsByService = new Map(containers.map((c) => [c.service, c]));

  return (
    <div className="space-y-4" data-testid="local-services-panel">
      <Card className="p-4 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div>
            <div className="flex items-center gap-2">
              <h3 className="text-h3 text-[var(--text-primary)]">{t("localServicesTitle")}</h3>
              <Badge
                tone={
                  stackState === "running"
                    ? "success"
                    : stackState === "unhealthy"
                      ? "warning"
                      : "neutral"
                }
                size="sm"
                dot
              >
                {stackState}
              </Badge>
              {totalDiskBytes != null && (
                <span className="text-micro font-mono text-[var(--text-tertiary)]">
                  {formatBytesShort(totalDiskBytes)}
                </span>
              )}
            </div>
            <p className="text-caption text-[var(--text-secondary)] mt-0.5">
              {t("localServicesSubtitle")}
            </p>
          </div>
          <Button
            variant="secondary"
            size="xs"
            loading={busy}
            leftIcon={<RefreshCw strokeWidth={1.75} />}
            onClick={() => void refreshAll()}
          >
            {t("localServicesRefreshBtn")}
          </Button>
        </div>

        {error && (
          <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
            {error}
          </Banner>
        )}
        {feedback && <Banner tone="success">{feedback}</Banner>}

        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="primary"
            size="xs"
            disabled={busy}
            leftIcon={<Play strokeWidth={1.75} />}
            onClick={() => void runLifecycle("start")}
          >
            {t("localServicesStartBtn")}
          </Button>
          <Button
            variant="secondary"
            size="xs"
            disabled={busy}
            leftIcon={<Square strokeWidth={1.75} />}
            onClick={() => void runLifecycle("stop")}
          >
            {t("localServicesStopBtn")}
          </Button>
          <Button
            variant="secondary"
            size="xs"
            disabled={busy}
            leftIcon={<RotateCcw strokeWidth={1.75} />}
            onClick={() => void runLifecycle("restart")}
          >
            {t("localServicesRestartBtn")}
          </Button>
          <Button
            variant="ghost"
            size="xs"
            disabled={busy}
            leftIcon={<FileText strokeWidth={1.75} />}
            onClick={() => void handleExportDiagnostics()}
          >
            {t("localServicesExportDiagBtn")}
          </Button>
        </div>

        {/* Live container rows with CPU/RAM/health metrics */}
        <div className="divide-y divide-[var(--border-hairline)] rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
          {serviceRows.map((svc) => {
            const metric = metricsByService.get(svc);
            return (
              <div
                key={svc}
                data-testid={`local-service-row-${svc}`}
                className="px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-code font-medium text-[var(--text-primary)]">{svc}</span>
                  {metric && (
                    <Badge
                      tone={metric.state === "running" ? "success" : "neutral"}
                      size="sm"
                      dot
                    >
                      {metric.health ? `${metric.state} · ${metric.health}` : metric.state}
                    </Badge>
                  )}
                  {metric?.cpuPercent != null && (
                    <span className="text-micro font-mono tabular-nums text-[var(--text-tertiary)]">
                      CPU {metric.cpuPercent.toFixed(1)}%
                    </span>
                  )}
                  {metric?.memoryUsageBytes != null && (
                    <span className="text-micro font-mono tabular-nums text-[var(--text-tertiary)]">
                      RAM {formatBytesShort(metric.memoryUsageBytes)}
                    </span>
                  )}
                  {svc === "voice-local" && (
                    <Badge tone="neutral" size="sm">
                      {t("localServicesVoiceLocalLabel")}
                    </Badge>
                  )}
                </div>
                <div className="flex items-center gap-1.5">
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={busy}
                    onClick={() => void runSingleRestart(svc)}
                  >
                    {t("localServicesRestartSingleBtn")}
                  </Button>
                  <Button variant="ghost" size="xs" onClick={() => setLogsService(svc)}>
                    {t("localServicesLogsBtn")}
                  </Button>
                </div>
              </div>
            );
          })}
        </div>

        {/* Autostart (local server + desktop app) & Stop-on-quit */}
        <div className="space-y-2.5 pt-1 border-t border-[var(--border-hairline)]">
          <div className="flex items-center justify-between gap-3">
            <div>
              <div className="text-body-sm text-[var(--text-primary)]">
                {t("localServicesAutostartLabel")}
              </div>
              {!autostartSupported && (
                <div className="text-micro text-[var(--text-tertiary)]">
                  {t("localServicesAutostartExternalNote")}
                </div>
              )}
            </div>
            <Switch
              checked={autostart}
              disabled={!autostartSupported}
              ariaLabel={t("localServicesAutostartLabel")}
              onCheckedChange={(checked) => {
                setAutostart(checked);
                void bridge.localServerAutostartSet?.(serverUrl, checked).catch((err) => {
                  setError(formatDesktopError(err));
                });
              }}
            />
          </div>

          {desktopAutostart.supported && (
            <>
              <div className="flex items-center justify-between gap-3">
                <span className="text-body-sm text-[var(--text-primary)]">
                  {t("localServicesDesktopAutostartLabel")}
                </span>
                <Switch
                  checked={desktopAutostart.enabled}
                  ariaLabel={t("localServicesDesktopAutostartLabel")}
                  onCheckedChange={(checked) => {
                    void bridge
                      .desktopAutostartSet?.(checked, desktopAutostart.minimizedToTray)
                      .then((next) => next && setDesktopAutostart(next))
                      .catch((err) => setError(formatDesktopError(err)));
                  }}
                />
              </div>
              {desktopAutostart.enabled && (
                <div className="flex items-center justify-between gap-3 pl-3">
                  <span className="text-caption text-[var(--text-secondary)]">
                    {t("localServicesDesktopAutostartMinLabel")}
                  </span>
                  <Switch
                    checked={desktopAutostart.minimizedToTray}
                    ariaLabel={t("localServicesDesktopAutostartMinLabel")}
                    onCheckedChange={(min) => {
                      void bridge
                        .desktopAutostartSet?.(desktopAutostart.enabled, min)
                        .then((next) => next && setDesktopAutostart(next))
                        .catch((err) => setError(formatDesktopError(err)));
                    }}
                  />
                </div>
              )}
            </>
          )}

          <div className="flex items-center justify-between gap-3">
            <span className="text-body-sm text-[var(--text-primary)]">
              {t("localServicesStopOnQuitLabel")}
            </span>
            <Switch
              checked={stopOnQuit}
              ariaLabel={t("localServicesStopOnQuitLabel")}
              onCheckedChange={(checked) => {
                setStopOnQuit(checked);
                void bridge.backgroundPrefsSet?.(checked);
              }}
            />
          </div>
        </div>

        {diagText && (
          <pre className="max-h-[160px] overflow-auto rounded-[var(--radius-sm)] bg-[var(--bg-canvas)] border border-[var(--border-hairline)] p-2.5 text-code text-[var(--text-secondary)] whitespace-pre-wrap">
            {diagText}
          </pre>
        )}

        {/* Uninstall actions (Full Purge requires explicit confirmation modal) */}
        <div className="pt-2 border-t border-[var(--border-hairline)] flex flex-wrap items-center justify-between gap-2">
          <span className="text-caption text-[var(--text-tertiary)]">
            {t("localServicesUninstallBtn")}
          </span>
          <div className="flex items-center gap-2">
            <Button
              variant="secondary"
              size="xs"
              disabled={busy}
              leftIcon={<Trash2 strokeWidth={1.75} />}
              onClick={() => void handleUninstall(false)}
            >
              {t("localServicesUninstallKeepDataBtn")}
            </Button>
            <Button
              variant="danger"
              size="xs"
              disabled={busy}
              leftIcon={<Trash2 strokeWidth={1.75} />}
              onClick={() => setPurgeConfirmOpen(true)}
            >
              {t("localServicesUninstallPurgeBtn")}
            </Button>
          </div>
        </div>
      </Card>

      <ResourcesSection
        serverUrl={serverUrl}
        locale={locale}
        sandboxProvider={deployStatus?.sandboxProvider ?? "docker"}
        bridge={bridge}
      />
      <ProxySection serverUrl={serverUrl} locale={locale} bridge={bridge} />

      <ContainerLogsDialog
        open={Boolean(logsService)}
        onOpenChange={(open) => {
          if (!open) setLogsService(null);
        }}
        serverUrl={serverUrl}
        service={logsService ?? "worker"}
        isEnterprise={isEnterprise}
        locale={locale}
        bridge={bridge}
      />

      <Modal
        open={purgeConfirmOpen}
        onOpenChange={setPurgeConfirmOpen}
        title={t("localServicesPurgeConfirmTitle")}
        maxWidthClass="max-w-[440px]"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setPurgeConfirmOpen(false)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={busy}
              onClick={() => void handleUninstall(true)}
            >
              {t("localServicesPurgeConfirmBtn")}
            </Button>
          </>
        }
      >
        <p className="text-body-sm text-[var(--text-secondary)]">
          {t("localServicesPurgeConfirmDesc")}
        </p>
      </Modal>
    </div>
  );
}
