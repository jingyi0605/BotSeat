import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  Download,
  FileText,
  MoreHorizontal,
  Play,
  RefreshCw,
  RotateCcw,
  ScrollText,
  Square,
  Trash2,
} from "lucide-react";
import {
  Banner,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  Modal,
  Switch,
  Tooltip,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  hostBridge,
  type CliCommandOutcome,
  type HostBridge,
  type LocalDeployStatusView,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { ContainerLogsDialog } from "./ContainerLogsDialog";
import {
  DEFAULT_LOCAL_API_PORT,
  PHASE_DESC_KEY,
  PHASE_LABEL_KEY,
  canManageLocalInstallation,
  componentLabelKey,
  describeHostError,
  formatBytesShort,
  isLocalDeploymentPhase,
  isLoopbackHost,
  isManagedPhase,
  normalizeStackState,
  phaseTone,
  type LocalServicePhase,
} from "./localServiceState";
import { ProxySection } from "./ProxySection";
import { RemoteAccessSection } from "./RemoteAccessSection";
import { ResourcesSection } from "./ResourcesSection";
import {
  SectionLabel,
  SettingsDisclosure,
  SettingsGroup,
  SettingsRow,
  StatusLabel,
} from "./SettingsUi";

export interface LocalServicesPanelProps {
  serverUrl: string;
  isEnterprise: boolean;
  locale: Locale;
  initialPanel?: string | null;
  bridge?: HostBridge;
  /** Opens the local deploy wizard. */
  onDeploy?: () => void;
  /** Called after a successful uninstall (the section then hides itself). */
  onUninstalled?: (purge: boolean) => void;
}

interface ContainerMetricItem {
  service: string;
  state: string;
  health?: string | null;
  cpuPercent?: number | null;
  memoryUsageBytes?: number | null;
  memoryLimitBytes?: number | null;
}

type ConfirmKind = "keep-data" | "purge";

function outcomeError(res: CliCommandOutcome | null | undefined): string | null {
  if (!res) return null;
  if (res.ok) return null;
  const json = res.json as Record<string, unknown> | null | undefined;
  const fromJson =
    json && typeof json.message === "string"
      ? json.message
      : json && typeof json.error === "string"
        ? json.error
        : null;
  return (fromJson || res.stderr || res.stdout || "").trim() || `exit ${res.exitCode}`;
}

export function LocalServicesPanel({
  serverUrl,
  isEnterprise,
  locale,
  initialPanel = null,
  bridge = hostBridge,
  onDeploy,
  onUninstalled,
}: LocalServicesPanelProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [deployStatus, setDeployStatus] = useState<LocalDeployStatusView | null>(null);
  const [phase, setPhase] = useState<LocalServicePhase>("checking");
  const [statusError, setStatusError] = useState<string | null>(null);
  const [sandboxProvider, setSandboxProvider] = useState<string | null>(null);
  const [containers, setContainers] = useState<ContainerMetricItem[]>([]);
  const [expectedServices, setExpectedServices] = useState<string[]>([]);
  const [totalDiskBytes, setTotalDiskBytes] = useState<number | null>(null);
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [autostartSupported, setAutostartSupported] = useState(true);
  const [stopOnQuit, setStopOnQuit] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [diagText, setDiagText] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<ConfirmKind | null>(null);
  const [detailsOpen, setDetailsOpen] = useState(initialPanel === "logs");
  const [logsService, setLogsService] = useState<string | null>(
    initialPanel === "logs" ? "worker" : null,
  );
  const refreshInFlightRef = useRef(false);

  const loopback = isLoopbackHost(serverUrl);
  const managedPort = deployStatus?.apiPort || DEFAULT_LOCAL_API_PORT;
  const manageable =
    deployStatus !== null &&
    deployStatus.installed &&
    deployStatus.cliAvailable &&
    canManageLocalInstallation(serverUrl, managedPort);

  const refreshAll = useCallback(async () => {
    if (refreshInFlightRef.current) return;
    refreshInFlightRef.current = true;
    setRefreshing(true);
    try {
      let deployError: unknown = null;
      const [st, bgPrefs] = await Promise.all([
        bridge.localDeployStatus?.().catch((err: unknown) => {
          deployError = err ?? new Error("localDeployStatus failed");
          return null;
        }) ?? Promise.resolve(null),
        bridge.backgroundPrefsGet?.().catch(() => null) ?? Promise.resolve(null),
      ]);
      if (bgPrefs) setStopOnQuit(bgPrefs.stopServiceOnQuit);
      setDeployStatus(st);

      if (!isLoopbackHost(serverUrl)) return;
      setStatusError(null);
      if (deployError || (!st && bridge.localDeployStatus)) {
        // Reading the local installation failed: never present that as "not installed".
        setPhase("unreachable");
        setStatusError(deployError ? describeHostError(deployError).message || null : null);
        return;
      }
      if (!st || !st.installed) {
        setPhase("not-installed");
        return;
      }
      if (!canManageLocalInstallation(serverUrl, st.apiPort || DEFAULT_LOCAL_API_PORT)) {
        setPhase("port-mismatch");
        return;
      }
      if (!st.cliAvailable) {
        setPhase("cli-missing");
        return;
      }

      const settle = <T,>(p: Promise<T> | undefined) =>
        (p ?? Promise.resolve(null)).then(
          (value) => ({ value, error: null as unknown }),
          (err: unknown) => ({ value: null, error: err }),
        );
      const [statusRes, ctrsRes, autoRes] = await Promise.all([
        settle(bridge.localServerStatus?.(serverUrl)),
        settle(bridge.localServerContainers?.(serverUrl)),
        settle(bridge.localServerAutostartGet?.(serverUrl)),
      ]);

      const status = statusRes.value;
      const stack =
        status?.json && typeof status.json.stack === "object" && status.json.stack
          ? (status.json.stack as Record<string, unknown>)
          : null;
      if (stack) {
        const next = normalizeStackState(stack.state);
        setPhase(next);
        setStatusError(next === "unreachable" ? String(stack.state ?? "") : null);
        setExpectedServices(
          Array.isArray(stack.expectedServices) ? stack.expectedServices.map(String) : [],
        );
        if (typeof status?.json?.sandboxProvider === "string") {
          setSandboxProvider(status.json.sandboxProvider);
        }
      } else {
        // Command failed or produced no structured JSON: surface a friendly state, keep details for the tip.
        setPhase("unreachable");
        setStatusError(
          statusRes.error
            ? describeHostError(statusRes.error).message
            : (outcomeError(status) ?? null),
        );
        setExpectedServices([]);
      }

      const ctrs = ctrsRes.value;
      if (ctrs?.json && Array.isArray(ctrs.json.containers)) {
        setContainers(ctrs.json.containers as ContainerMetricItem[]);
        setTotalDiskBytes(
          typeof ctrs.json.totalDiskUsageBytes === "number" ? ctrs.json.totalDiskUsageBytes : null,
        );
      } else {
        setContainers([]);
        setTotalDiskBytes(null);
      }

      const auto = autoRes.value;
      if (auto?.json && typeof auto.json.enabled === "boolean") {
        setAutostart(auto.json.enabled);
        setAutostartSupported(
          typeof auto.json.serviceSupported === "boolean" ? auto.json.serviceSupported : true,
        );
      } else {
        setAutostart(null);
      }
    } finally {
      refreshInFlightRef.current = false;
      setRefreshing(false);
    }
  }, [bridge, serverUrl]);

  // Remote servers never touch the local bridge.
  useEffect(() => {
    if (!loopback) return;
    void refreshAll();
  }, [refreshAll, loopback]);

  // Visibility-aware polling (10s when visible, paused when the window is hidden). Stops only when
  // the install record itself rules out a local deployment; a transient "not-installed" stack state
  // reported by the CLI while the installation still exists (update/reinstall) keeps polling.
  const notLocalDeployment =
    phase === "port-mismatch" || (phase === "not-installed" && deployStatus?.installed !== true);
  const keepPolling = loopback && !notLocalDeployment;
  useEffect(() => {
    if (!keepPolling) return;
    const timer = window.setInterval(() => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void refreshAll();
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [refreshAll, keepPolling]);

  // Re-check whenever the window returns to the foreground, even after polling stopped, so a
  // deployment made outside the app (e.g. via the CLI) shows up without reopening Settings.
  useEffect(() => {
    if (!loopback || typeof window === "undefined") return;
    const recheck = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void refreshAll();
    };
    window.addEventListener("focus", recheck);
    document.addEventListener("visibilitychange", recheck);
    return () => {
      window.removeEventListener("focus", recheck);
      document.removeEventListener("visibilitychange", recheck);
    };
  }, [refreshAll, loopback]);

  /** Runs a CLI action and refreshes; resolves to whether the command succeeded. */
  const runAction = async (
    key: string,
    action: () => Promise<CliCommandOutcome | null>,
  ): Promise<boolean> => {
    setBusy(key);
    setError(null);
    setFeedback(null);
    let ok = false;
    try {
      const res = await action();
      const failure = outcomeError(res);
      if (failure) setError(failure);
      else if (res) {
        ok = true;
        setFeedback(t("localServicesActionDone"));
      }
      await refreshAll();
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(null);
    }
    return ok;
  };

  const runLifecycle = (action: "start" | "stop" | "restart") =>
    runAction(action, async () =>
      bridge.localServerLifecycle ? bridge.localServerLifecycle(serverUrl, action) : null,
    );

  const runSingleRestart = (service: string) =>
    runAction(`restart:${service}`, async () =>
      bridge.localServerRestartService
        ? bridge.localServerRestartService(serverUrl, service, isEnterprise)
        : null,
    );

  const handleUninstall = async (purge: boolean) => {
    // Keep the confirmation open until the command finishes so its loading state is visible.
    const ok = await runAction(purge ? "purge" : "keep-data", async () =>
      bridge.localServerUninstall ? bridge.localServerUninstall(serverUrl, purge) : null,
    );
    setConfirm(null);
    // The section hides itself once nothing is installed, so the page shows the confirmation.
    if (ok) onUninstalled?.(purge);
  };

  const handleExportDiagnostics = async () => {
    if (!bridge.localServerExportDiagnostics) return;
    setBusy("diag");
    setError(null);
    try {
      const text = await bridge.localServerExportDiagnostics(serverUrl);
      setDiagText(text);
      void navigator.clipboard?.writeText(text).catch(() => {});
      setFeedback(t("localServicesDiagCopied"));
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setBusy(null);
    }
  };

  // Only a BotSeat deployed on this computer (installed, and the app is connected to its loopback
  // address and port) gets this section. Remote servers, other local ports and computers without
  // an installation see nothing here; deploying is offered by the sign-in flow (Switch server).
  if (!loopback || !isLocalDeploymentPhase(phase)) return null;

  const tone = phaseTone(phase);
  const descKey = PHASE_DESC_KEY[phase];
  const managed = manageable && isManagedPhase(phase);
  // Only an unmanaged, unreadable install makes "Retry" the primary button; a managed stack keeps
  // Start/Stop there, so the menu's refresh stays available.
  const primaryIsRetry = !managed && phase === "unreachable";
  const isBusy = busy !== null;
  const running = phase === "running" || phase === "starting" || phase === "unhealthy";

  // Only real data: live containers first, otherwise the services the CLI says it expects.
  const serviceNames = Array.from(
    new Set(containers.length > 0 ? containers.map((c) => c.service) : expectedServices),
  ).filter((svc) => !(isEnterprise && svc === "voice-local"));
  const metricsByService = new Map(containers.map((c) => [c.service, c]));
  const runningCount = serviceNames.filter(
    (svc) => metricsByService.get(svc)?.state === "running",
  ).length;

  const description = t(descKey);
  const disk = formatBytesShort(totalDiskBytes);
  const statusTip = [
    disk ? tv("localServicesDiskUsage", { size: disk }) : null,
    t("localServicesManageTip"),
    statusError ? tv("localServicesErrorDetail", { error: statusError }) : null,
  ]
    .filter(Boolean)
    .join("\n\n");

  let primaryControl: ReactNode = null;
  if (managed) {
    primaryControl = running ? (
      <Button
        variant="secondary"
        size="xs"
        loading={busy === "stop"}
        disabled={isBusy}
        leftIcon={<Square strokeWidth={1.75} />}
        onClick={() => void runLifecycle("stop")}
      >
        {t("localServicesStopBtn")}
      </Button>
    ) : (
      <Button
        variant="primary"
        size="xs"
        loading={busy === "start"}
        disabled={isBusy || phase === "updating"}
        leftIcon={<Play strokeWidth={1.75} />}
        onClick={() => void runLifecycle("start")}
      >
        {t("localServicesStartBtn")}
      </Button>
    );
  } else if (primaryIsRetry) {
    primaryControl = (
      <Button
        variant="secondary"
        size="xs"
        loading={refreshing}
        onClick={() => void refreshAll()}
      >
        {t("settingsServerRetryBtn")}
      </Button>
    );
  } else if (phase === "cli-missing" && onDeploy) {
    primaryControl = (
      <Button variant="secondary" size="xs" onClick={onDeploy}>
        {t("localServicesReinstallBtn")}
      </Button>
    );
  }

  const moreMenu = (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <IconButton
          label={t("localServicesMoreLabel")}
          size="sm"
          variant="ghost"
          data-testid="local-services-more"
        >
          <MoreHorizontal strokeWidth={1.75} />
        </IconButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-[200px]">
        {/* Never repeat the primary button's action in the menu. */}
        {!primaryIsRetry ? (
          <DropdownMenuItem
            icon={<RefreshCw strokeWidth={1.75} />}
            disabled={refreshing}
            onSelect={() => void refreshAll()}
          >
            {t("localServicesRefreshBtn")}
          </DropdownMenuItem>
        ) : null}
        {managed ? (
          <>
            <DropdownMenuItem
              icon={<RotateCcw strokeWidth={1.75} />}
              disabled={isBusy}
              onSelect={() => void runLifecycle("restart")}
            >
              {t("localServicesRestartBtn")}
            </DropdownMenuItem>
            <DropdownMenuItem
              icon={<ScrollText strokeWidth={1.75} />}
              onSelect={() => setLogsService(serviceNames[0] ?? "worker")}
            >
              {t("localServicesViewLogsBtn")}
            </DropdownMenuItem>
            <DropdownMenuItem
              icon={<FileText strokeWidth={1.75} />}
              disabled={isBusy}
              onSelect={() => void handleExportDiagnostics()}
            >
              {t("localServicesExportDiagBtn")}
            </DropdownMenuItem>
          </>
        ) : null}
        {onDeploy && phase !== "cli-missing" ? (
          <DropdownMenuItem icon={<Download strokeWidth={1.75} />} onSelect={onDeploy}>
            {t("localServicesReinstallBtn")}
          </DropdownMenuItem>
        ) : null}
        {managed ? (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              icon={<Trash2 strokeWidth={1.75} />}
              disabled={isBusy}
              onSelect={() => setConfirm("keep-data")}
            >
              {t("localServicesUninstallKeepDataBtn")}
            </DropdownMenuItem>
            <DropdownMenuItem
              danger
              icon={<Trash2 strokeWidth={1.75} />}
              disabled={isBusy}
              onSelect={() => setConfirm("purge")}
            >
              {t("localServicesUninstallPurgeBtn")}
            </DropdownMenuItem>
          </>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );

  return (
    <div
      data-testid="local-services-panel"
      data-settings-anchor="local-services"
      className="space-y-6"
    >
      <section>
        <SectionLabel>{t("localServicesSectionLabel")}</SectionLabel>
        <SettingsGroup testId="local-services-group">
          <SettingsRow
            title={
              <span className="inline-flex items-center gap-2.5">
                <span>{t("localServicesServiceTitle")}</span>
                <StatusLabel
                  tone={tone}
                  pulse={phase === "starting" || phase === "updating"}
                  testId="local-services-status"
                >
                  {t(PHASE_LABEL_KEY[phase])}
                </StatusLabel>
              </span>
            }
            tip={statusTip}
            description={description}
            control={
              <div className="flex items-center gap-1.5">
                {primaryControl}
                {moreMenu}
              </div>
            }
          />

          {error ? (
            <div className="pb-3">
              <Banner tone="danger">{error}</Banner>
            </div>
          ) : null}
          {feedback && !error ? (
            <div role="status" className="pb-2.5 text-[12px] text-[var(--status-success-fg)]">
              {feedback}
            </div>
          ) : null}

          {managed ? (
            <>
              <SettingsRow
                title={t("localServicesAutostartLabel")}
                description={
                  !autostartSupported ? t("localServicesAutostartExternalNote") : undefined
                }
                control={
                  <Switch
                    checked={autostart === true}
                    disabled={!autostartSupported || autostart === null}
                    ariaLabel={t("localServicesAutostartLabel")}
                    onCheckedChange={(checked) => {
                      setAutostart(checked);
                      void bridge
                        .localServerAutostartSet?.(serverUrl, checked)
                        .then((res) => {
                          const failure = outcomeError(res);
                          if (failure) {
                            setAutostart(!checked);
                            setError(failure);
                          }
                        })
                        .catch((err) => {
                          setAutostart(!checked);
                          setError(formatDesktopError(err));
                        });
                    }}
                  />
                }
              />
            </>
          ) : null}

          {manageable ? (
            <SettingsRow
              title={t("localServicesStopOnQuitLabel")}
              control={
                <Switch
                  checked={stopOnQuit}
                  ariaLabel={t("localServicesStopOnQuitLabel")}
                  onCheckedChange={(checked) => {
                    setStopOnQuit(checked);
                    void bridge.backgroundPrefsSet?.(checked).catch((err) => {
                      setStopOnQuit(!checked);
                      setError(formatDesktopError(err));
                    });
                  }}
                />
              }
            />
          ) : null}

          {managed ? (
            <SettingsDisclosure
              title={t("localServicesDetailsTitle")}
              summary={
                serviceNames.length > 0
                  ? tv("localServicesDetailsSummary", {
                      running: runningCount,
                      total: serviceNames.length,
                    })
                  : null
              }
              open={detailsOpen}
              onOpenChange={setDetailsOpen}
              testId="local-services-details"
            >
              {serviceNames.length === 0 ? (
                <p className="py-1.5 pl-[22px] text-[12px] text-[var(--text-tertiary)]">
                  {t("localServicesDetailsEmpty")}
                </p>
              ) : (
                <ul className="space-y-0.5 pl-[22px]">
                  {serviceNames.map((svc) => {
                    const metric = metricsByService.get(svc);
                    const labelKey = componentLabelKey(svc);
                    const state = metric?.state ?? "exited";
                    const svcTone =
                      state === "running"
                        ? metric?.health && metric.health !== "healthy"
                          ? "warning"
                          : "success"
                        : "neutral";
                    const tipLines = [
                      `${t("localServicesMetricName")}: ${svc}`,
                      `${t("localServicesMetricState")}: ${metric?.health ? `${state} · ${metric.health}` : state}`,
                      metric?.cpuPercent != null
                        ? `${t("localServicesMetricCpu")}: ${metric.cpuPercent.toFixed(1)}%`
                        : null,
                      formatBytesShort(metric?.memoryUsageBytes)
                        ? `${t("localServicesMetricMemory")}: ${formatBytesShort(metric?.memoryUsageBytes)}`
                        : null,
                    ].filter(Boolean);
                    return (
                      <li
                        key={svc}
                        data-testid={`local-service-row-${svc}`}
                        className="flex min-h-[34px] items-center justify-between gap-3"
                      >
                        <Tooltip
                          content={
                            <span className="whitespace-pre-line">{tipLines.join("\n")}</span>
                          }
                          align="start"
                          delayDuration={200}
                        >
                          <span
                            tabIndex={0}
                            className="inline-flex min-w-0 items-center gap-2 rounded-[6px] text-[12.5px] text-[var(--text-primary)] outline-none focus-visible:shadow-[var(--shadow-focus)]"
                            data-testid={`local-service-label-${svc}`}
                          >
                            <StatusLabel tone={svcTone}>
                              <span className="text-[var(--text-primary)]">
                                {labelKey ? t(labelKey) : svc}
                              </span>
                            </StatusLabel>
                          </span>
                        </Tooltip>
                        <span className="flex shrink-0 items-center gap-0.5">
                          <Button
                            variant="ghost"
                            size="xs"
                            loading={busy === `restart:${svc}`}
                            disabled={isBusy}
                            onClick={() => void runSingleRestart(svc)}
                          >
                            {t("localServicesRestartSingleBtn")}
                          </Button>
                          <Button variant="ghost" size="xs" onClick={() => setLogsService(svc)}>
                            {t("localServicesLogsBtn")}
                          </Button>
                        </span>
                      </li>
                    );
                  })}
                </ul>
              )}
            </SettingsDisclosure>
          ) : null}
        </SettingsGroup>
      </section>

      {manageable ? (
        <>
          <ResourcesSection
            serverUrl={serverUrl}
            locale={locale}
            sandboxProvider={sandboxProvider ?? deployStatus?.sandboxProvider ?? "docker"}
            bridge={bridge}
          />
          <ProxySection serverUrl={serverUrl} locale={locale} bridge={bridge} />
          <RemoteAccessSection serverUrl={serverUrl} locale={locale} bridge={bridge} />
        </>
      ) : null}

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
        open={diagText !== null}
        onOpenChange={(open) => {
          if (!open) setDiagText(null);
        }}
        title={t("localServicesDiagTitle")}
        description={t("localServicesDiagCopied")}
        size="lg"
      >
        <pre className="max-h-[360px] overflow-auto whitespace-pre-wrap rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-2.5 text-code text-[var(--text-secondary)]">
          {diagText}
        </pre>
      </Modal>

      <Modal
        open={confirm !== null}
        onOpenChange={(open) => {
          if (!open) setConfirm(null);
        }}
        title={
          confirm === "purge"
            ? t("localServicesPurgeConfirmTitle")
            : t("localServicesKeepDataConfirmTitle")
        }
        maxWidthClass="max-w-[440px]"
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setConfirm(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant={confirm === "purge" ? "danger" : "primary"}
              size="sm"
              loading={busy === "purge" || busy === "keep-data"}
              onClick={() => void handleUninstall(confirm === "purge")}
            >
              {confirm === "purge"
                ? t("localServicesPurgeConfirmBtn")
                : t("localServicesKeepDataConfirmBtn")}
            </Button>
          </>
        }
      >
        <p className="text-body-sm text-[var(--text-secondary)]">
          {confirm === "purge"
            ? t("localServicesPurgeConfirmDesc")
            : t("localServicesKeepDataConfirmDesc")}
        </p>
      </Modal>
    </div>
  );
}
