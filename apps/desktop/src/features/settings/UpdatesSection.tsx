import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, CheckCircle2, Download, LoaderCircle, RefreshCw, ShieldAlert, ShieldCheck } from "lucide-react";
import { Badge, Banner, Button, Card, MarkdownText, SegmentedControl } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  formatDesktopError,
  hostBridge,
  type CliVersionReconcileStatusView,
  type DesktopUpdateChangedEvent,
  type DesktopUpdateCheckView,
  type DesktopUpdateStatusView,
  type HostBridge,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { BusyBotEntry, ServerUpdateView, SystemVersionView } from "../../lib/types";
import { botSeatCompatibility, compareBotSeatVersions } from "../../lib/version-compatibility";

export interface UpdatesSectionProps {
  api?: WorkspaceApi | null;
  locale: Locale;
  isHostedWeb: boolean;
  isEnterprise: boolean;
  serverInstanceVersion: string;
  bridge?: HostBridge;
}

const FAILURE_KEY_MAP: Record<string, AppMessageKey> = {
  "service-unavailable": "updatesErrServiceUnavailable",
  "feed-http-status": "updatesErrFeedHttpStatus",
  "feed-malformed": "updatesErrFeedMalformed",
  "signature-invalid": "updatesErrSignatureInvalid",
  "download-failed": "updatesErrDownloadFailed",
  "apply-unsupported": "updatesErrApplyUnsupported",
  unknown: "updatesErrUnknown",
};

const UPDATE_STEP_KEYS: readonly AppMessageKey[] = [
  "settingsUpdatesStepPrepare",
  "settingsUpdatesStepDownload",
  "settingsUpdatesStepBackup",
  "settingsUpdatesStepRestart",
  "settingsUpdatesStepVerify",
] as const;

function resolveServerUpdateStep(phase: string | null | undefined): {
  step: number | null;
  rollingBack: boolean;
} {
  if (phase === "rolling-back") {
    return { step: null, rollingBack: true };
  }
  switch (phase) {
    case "queued":
    case "pending":
    case "checking":
      return { step: 0, rollingBack: false };
    case "downloading":
    case "pulling":
      return { step: 1, rollingBack: false };
    case "backing-up":
      return { step: 2, rollingBack: false };
    case "restarting":
      return { step: 3, rollingBack: false };
    case "verifying":
    case "updating-cli":
      return { step: 4, rollingBack: false };
    case "complete":
      return { step: 5, rollingBack: false };
    default:
      return { step: null, rollingBack: false };
  }
}

export function UpdatesSection({
  api = null,
  locale,
  isHostedWeb,
  isEnterprise,
  serverInstanceVersion,
  bridge = hostBridge,
}: UpdatesSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [status, setStatus] = useState<
    (DesktopUpdateStatusView & { downloadedVersion?: string | null }) | null
  >(null);
  const [sysVersion, setSysVersion] = useState<SystemVersionView | null>(null);
  const [serverUpdate, setServerUpdate] = useState<ServerUpdateView | null>(null);
  const [serverReconnecting, setServerReconnecting] = useState(false);
  const [busyBots, setBusyBots] = useState<BusyBotEntry[]>([]);
  const [serverUpdating, setServerUpdating] = useState(false);
  const [channelSaving, setChannelSaving] = useState(false);
  const [localTrack, setLocalTrack] = useState<"stable" | "beta">("stable");
  const [serverChannel, setServerChannel] = useState<"stable" | "beta" | null>(null);
  const [checking, setChecking] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [downloadedVersion, setDownloadedVersion] = useState<string | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<DesktopUpdateChangedEvent | null>(null);
  const [checkResult, setCheckResult] = useState<DesktopUpdateCheckView | null>(null);
  const [cliReconcile, setCliReconcile] = useState<CliVersionReconcileStatusView | null>(null);
  const [reconcilingCli, setReconcilingCli] = useState(false);
  const [cliSyncedNotice, setCliSyncedNotice] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const effectiveChannel: "stable" | "beta" = serverChannel ?? localTrack;
  const desktopVersion = status?.currentVersion ?? "0.1.0-beta.2";

  const refreshServerState = useCallback(async () => {
    if (!api) return;
    const [ver, srvUpd, ch, busy] = await Promise.all([
      api.getSystemVersion?.().catch(() => null) ?? Promise.resolve(null),
      api.getSystemUpdate?.().catch(() => null) ?? Promise.resolve(null),
      api.getUpdateChannel?.().catch(() => null) ?? Promise.resolve(null),
      api.getBusyBots?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    if (!ver && !srvUpd) {
      setServerReconnecting(true);
      return;
    }
    setServerReconnecting(false);
    if (ver) {
      setSysVersion(ver);
      if (ver.updateChannel === "beta" || ver.updateChannel === "stable") {
        setServerChannel(ver.updateChannel);
      }
    }
    if (srvUpd) setServerUpdate(srvUpd);
    if (ch) setServerChannel(ch.channel);
    if (busy) setBusyBots(busy.bots ?? []);
  }, [api]);

  useEffect(() => {
    if (isHostedWeb) return;
    let active = true;
    void bridge
      .desktopUpdateStatus?.()
      .then((res) => {
        if (!active) return;
        setStatus(res);
        setLocalTrack(res.track);
        setDownloadedVersion(res.downloadedVersion ?? null);
      })
      .catch(() => {});

    void bridge
      .localDeployCliReconcileStatus?.()
      .then((res) => {
        if (active) setCliReconcile(res);
      })
      .catch(() => {});

    const unsub = bridge.subscribeDesktopUpdateChanged?.((ev) => {
      if (!active) return;
      setDownloadProgress(ev);
      if (ev.phase === "ready-to-install" && ev.version) {
        setDownloadedVersion(ev.version);
      }
    });

    return () => {
      active = false;
      unsub?.();
    };
  }, [bridge, isHostedWeb]);

  useEffect(() => {
    if (!api) return;
    void refreshServerState();
  }, [api, refreshServerState]);

  const isServerUpdating =
    serverUpdate?.status === "updating" ||
    serverUpdate?.request?.status === "queued" ||
    serverUpdate?.request?.status === "running";

  useEffect(() => {
    if (!api || (!isServerUpdating && !serverReconnecting)) return;
    const interval = window.setInterval(
      () => void refreshServerState(),
      isServerUpdating ? 1_500 : 5_000,
    );
    return () => window.clearInterval(interval);
  }, [api, isServerUpdating, serverReconnecting, refreshServerState]);

  const serverCurrentVersion =
    sysVersion?.releaseVersion ?? serverUpdate?.currentVersion ?? serverInstanceVersion;

  const compatibility =
    !isHostedWeb && sysVersion
      ? botSeatCompatibility(
          desktopVersion,
          sysVersion.releaseVersion,
          sysVersion.apiProtocolVersion,
          {
            minimumClientVersion: sysVersion.minimumClientVersion,
            maximumClientVersionExclusive: sysVersion.maximumClientVersionExclusive,
            recommendedClientVersion: sysVersion.recommendedClientVersion,
          },
        )
      : null;

  const serverTarget =
    !isHostedWeb &&
    sysVersion &&
    (compatibility === "server-update-required" ||
      (compatibility === "update-recommended" &&
        (compareBotSeatVersions(desktopVersion, sysVersion.releaseVersion) ?? 0) > 0))
      ? desktopVersion
      : null;

  const handleChannelChange = async (next: "stable" | "beta") => {
    if (channelSaving) return;
    const prevLocal = localTrack;
    const prevServer = serverChannel;
    setChannelSaving(true);
    setLocalTrack(next);
    setServerChannel(next);
    setError(null);
    try {
      await Promise.all([
        !isHostedWeb ? bridge.desktopUpdateSetTrack?.(next) : Promise.resolve(),
        !isEnterprise ? api?.putUpdateChannel?.(next) : Promise.resolve(),
      ]);
      await refreshServerState();
    } catch (err) {
      setLocalTrack(prevLocal);
      setServerChannel(prevServer);
      setError(formatDesktopError(err));
      void refreshServerState();
    } finally {
      setChannelSaving(false);
    }
  };

  const handleTriggerServerUpdate = async () => {
    if (!api?.triggerSystemUpdate || isEnterprise) return;
    setServerUpdating(true);
    setError(null);
    try {
      const latestBusy = await (api.getBusyBots?.().catch(() => null) ?? Promise.resolve(null));
      if (latestBusy && latestBusy.bots.length > 0) {
        setBusyBots(latestBusy.bots);
        return;
      }
      const next = await api.triggerSystemUpdate(serverTarget ?? undefined);
      setServerUpdate(next);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setServerUpdating(false);
    }
  };

  const handleCheck = async () => {
    if (!bridge.desktopUpdateCheck) return;
    setChecking(true);
    setError(null);
    try {
      const [res] = await Promise.all([
        bridge.desktopUpdateCheck(effectiveChannel),
        refreshServerState(),
      ]);
      setCheckResult(res);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setChecking(false);
    }
  };

  const handleDownload = async () => {
    if (!bridge.desktopUpdateDownload) return;
    setDownloading(true);
    setError(null);
    try {
      const ver = await bridge.desktopUpdateDownload(effectiveChannel);
      if (ver) setDownloadedVersion(ver);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setDownloading(false);
    }
  };

  const handleInstall = async () => {
    if (!bridge.desktopUpdateInstall) return;
    setInstalling(true);
    setError(null);
    try {
      await bridge.desktopUpdateInstall(effectiveChannel);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setInstalling(false);
    }
  };

  const handleReconcileCli = async () => {
    if (!bridge.localDeployReconcileCli) return;
    setReconcilingCli(true);
    setError(null);
    setCliSyncedNotice(false);
    try {
      await bridge.localDeployReconcileCli();
      setCliSyncedNotice(true);
      const next = await bridge.localDeployCliReconcileStatus?.().catch(() => null);
      if (next) setCliReconcile(next);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setReconcilingCli(false);
    }
  };

  const localizedFailure = (kind?: string | null): string => {
    const key = kind ? FAILURE_KEY_MAP[kind] : undefined;
    return t(key ?? "updatesErrUnknown");
  };

  const activePhase = serverUpdate?.phase ?? serverUpdate?.request?.phase ?? null;
  const activeMessage = serverUpdate?.message ?? serverUpdate?.request?.message ?? null;
  const serverProgress = resolveServerUpdateStep(activePhase);
  const agentOnline = serverUpdate?.updaterAvailable ?? serverUpdate?.agentAvailable ?? false;

  return (
    <Card className="p-5 space-y-4" data-testid="settings-updates-panel">
      <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsUpdatesTitle")}</h2>

      {error && (
        <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
          {error}
        </Banner>
      )}

      {(compatibility === "client-update-required" ||
        compatibility === "server-update-required") && (
        <Banner tone="warning" icon={<AlertTriangle strokeWidth={1.75} />}>
          {compatibility === "client-update-required"
            ? t("versionMismatchClientRequiredDesc")
            : t("versionMismatchServerRequiredDesc")}
        </Banner>
      )}

      {!isHostedWeb && cliReconcile?.needsReconcile && (
        <Banner tone="warning" icon={<ShieldAlert strokeWidth={1.75} />}>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span>
              {t("updatesCliSyncNeeded")} (CLI v{cliReconcile.installedVersion} → v
              {cliReconcile.expectedVersion})
            </span>
            <Button
              type="button"
              variant="secondary"
              size="xs"
              loading={reconcilingCli}
              leftIcon={<Download strokeWidth={1.75} />}
              onClick={() => void handleReconcileCli()}
            >
              {t("updatesCliSyncBtn")}
            </Button>
          </div>
        </Banner>
      )}

      {cliSyncedNotice && (
        <Banner tone="success" icon={<CheckCircle2 strokeWidth={1.75} />}>
          {t("updatesCliSynced")}
        </Banner>
      )}

      <div className="space-y-3">
        {!isEnterprise && (
          <div
            className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex flex-wrap items-center justify-between gap-3"
            data-testid="settings-update-channel-row"
          >
            <div className="space-y-0.5">
              <div className="text-body-sm font-medium text-[var(--text-primary)]">
                {t("settingsUpdatesChannelTitle")}
              </div>
              <div className="text-caption text-[var(--text-secondary)]">
                {effectiveChannel === "beta"
                  ? t("settingsUpdatesChannelBetaDesc")
                  : t("settingsUpdatesChannelStableDesc")}
              </div>
            </div>
            <SegmentedControl<"stable" | "beta">
              ariaLabel={t("settingsUpdatesChannelTitle")}
              size="xs"
              value={effectiveChannel}
              onChange={(val) => void handleChannelChange(val)}
              options={[
                { value: "stable", label: "Stable" },
                { value: "beta", label: "Beta" },
              ]}
            />
          </div>
        )}

        {!isHostedWeb && (
          <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <div className="text-body-sm font-medium text-[var(--text-primary)]">
                  {t("settingsUpdatesDesktopTitle")}
                </div>
                <div className="text-caption font-mono text-[var(--text-tertiary)]">
                  v{desktopVersion}
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  variant="secondary"
                  size="xs"
                  loading={checking}
                  leftIcon={<RefreshCw strokeWidth={1.75} />}
                  onClick={() => void handleCheck()}
                >
                  {t("updatesDesktopCheckBtn")}
                </Button>
              </div>
            </div>

            {downloadProgress?.phase === "downloading" && (
              <div className="text-micro font-mono text-[var(--text-secondary)]">
                {downloadProgress.downloadedBytes.toLocaleString()}
                {downloadProgress.totalBytes
                  ? ` / ${downloadProgress.totalBytes.toLocaleString()} B`
                  : " B"}
              </div>
            )}

            {checkResult && (
              <div className="space-y-2.5 pt-2 border-t border-[var(--border-hairline)]">
                {checkResult.failureKind ? (
                  <Banner tone="warning" icon={<ShieldAlert strokeWidth={1.75} />}>
                    {t("updatesDesktopFailurePrefix")} {localizedFailure(checkResult.failureKind)}
                  </Banner>
                ) : checkResult.available ? (
                  <div className="space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <Badge tone="success" dot>
                          {t("updatesDesktopAvailablePrefix")} {checkResult.version}
                        </Badge>
                        {checkResult.pubDate && (
                          <span className="text-micro text-[var(--text-tertiary)]">
                            {checkResult.pubDate}
                          </span>
                        )}
                      </div>
                      {status?.configured !== false && (
                        <div className="flex items-center gap-1.5">
                          {downloadedVersion === checkResult.version ? (
                            <Button
                              variant="primary"
                              size="xs"
                              loading={installing}
                              leftIcon={<Download strokeWidth={1.75} />}
                              onClick={() => void handleInstall()}
                            >
                              {t("updatesDesktopReadyInstallBtn")}
                            </Button>
                          ) : (
                            <>
                              <Button
                                variant="secondary"
                                size="xs"
                                loading={downloading}
                                leftIcon={<Download strokeWidth={1.75} />}
                                onClick={() => void handleDownload()}
                              >
                                {t("updatesDesktopDownloadBtn")}
                              </Button>
                              <Button
                                variant="primary"
                                size="xs"
                                loading={installing}
                                onClick={() => void handleInstall()}
                              >
                                {t("updatesDesktopInstallBtn")}
                              </Button>
                            </>
                          )}
                        </div>
                      )}
                    </div>
                    {checkResult.notes && (
                      <div className="space-y-1">
                        <div className="text-micro text-[var(--text-tertiary)]">
                          {t("updatesDesktopNotesTitle")}
                        </div>
                        <div className="max-h-[220px] overflow-auto rounded-[var(--radius-sm)] bg-[var(--bg-canvas)] border border-[var(--border-hairline)] p-3">
                          <MarkdownText content={checkResult.notes} compact />
                        </div>
                        {checkResult.notesTruncated && (
                          <div className="text-micro text-[var(--text-tertiary)]">
                            {t("updatesDesktopNotesTruncated")}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="flex items-center gap-2 text-caption text-[var(--text-secondary)]">
                    <CheckCircle2 className="w-4 h-4 shrink-0" strokeWidth={1.75} />
                    <span>{t("updatesDesktopUpToDate")}</span>
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        <div
          className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-3"
          data-testid="settings-server-update-card"
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-0.5">
              <div className="flex items-center gap-2">
                <span className="text-body-sm font-medium text-[var(--text-primary)]">
                  {t("settingsUpdatesServerTitle")}
                </span>
                {serverUpdate ? (
                  <Badge tone={agentOnline ? "success" : "neutral"} size="sm" dot>
                    {agentOnline
                      ? t("settingsUpdatesServerAgentOnline")
                      : t("settingsUpdatesServerAgentOffline")}
                  </Badge>
                ) : null}
              </div>
              <div className="text-caption font-mono text-[var(--text-tertiary)]">
                {serverCurrentVersion}
                {serverTarget ? ` -> ${serverTarget}` : ""}
                {serverUpdate?.request ? ` · ${serverUpdate.request.status}` : ""}
              </div>
              {serverTarget && !isServerUpdating && (
                <div className="text-caption text-[var(--text-secondary)]">
                  {t("settingsUpdatesServerTargetAvailable")} {serverTarget}
                </div>
              )}
              {busyBots.length > 0 && !isServerUpdating && (
                <div className="text-caption text-[var(--warning)]">
                  {t("settingsUpdatesServerBusyHint")}{" "}
                  {busyBots.map((b) => b.name).join(", ")}
                </div>
              )}
            </div>
            {isEnterprise ? (
              <Badge tone="enterprise">{t("settingsUpdatesEnterpriseReadonly")}</Badge>
            ) : api?.triggerSystemUpdate && !isServerUpdating ? (
              <Button
                variant="secondary"
                size="xs"
                loading={serverUpdating}
                disabled={(serverUpdate ? !agentOnline : false) || busyBots.length > 0}
                onClick={() => void handleTriggerServerUpdate()}
              >
                {t("settingsUpdatesServerTriggerBtn")}
              </Button>
            ) : null}
          </div>

          {!isServerUpdating &&
            (serverUpdate?.status === "error" || serverUpdate?.request?.status === "error") &&
            activeMessage && (
              <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
                {activeMessage}
              </Banner>
            )}

          {isServerUpdating && (
            <div
              className="pt-2.5 border-t border-[var(--border-hairline)] space-y-2.5"
              data-testid="server-update-progress"
            >
              <div className="flex gap-1" aria-hidden="true">
                {UPDATE_STEP_KEYS.map((stepKey, idx) => (
                  <div
                    key={stepKey}
                    className={`h-1 flex-1 rounded-full ${
                      serverProgress.step !== null && idx <= serverProgress.step
                        ? "bg-[var(--accent)]"
                        : "bg-[var(--border-hairline)]"
                    }`}
                  />
                ))}
              </div>
              <div className="flex items-center gap-2 text-caption font-medium text-[var(--text-primary)]">
                <LoaderCircle className="w-3.5 h-3.5 shrink-0 animate-spin" strokeWidth={1.75} />
                <span>
                  {serverReconnecting
                    ? t("settingsUpdatesServerReconnecting")
                    : serverProgress.rollingBack
                      ? t("settingsUpdatesServerRollingBack")
                      : activeMessage || t("settingsUpdatesServerTitle")}
                </span>
              </div>
              {!serverProgress.rollingBack && (
                <div className="flex flex-wrap gap-3 text-micro text-[var(--text-tertiary)]">
                  {UPDATE_STEP_KEYS.map((stepKey, idx) => (
                    <span
                      key={stepKey}
                      className={
                        serverProgress.step === idx
                          ? "font-medium text-[var(--text-primary)]"
                          : undefined
                      }
                    >
                      {t(stepKey)}
                    </span>
                  ))}
                </div>
              )}
              {serverUpdate?.safeToCloseDesktop && (
                <div className="flex items-center gap-1.5 text-micro text-[var(--text-tertiary)]">
                  <ShieldCheck className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                  <span>{t("settingsUpdatesServerSafeToClose")}</span>
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </Card>
  );
}
