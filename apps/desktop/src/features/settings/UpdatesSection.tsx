import { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  Download,
  LoaderCircle,
  Server,
  ShieldAlert,
  ShieldCheck,
  Wifi,
} from "lucide-react";
import { Badge, Banner, Button, MarkdownText, SegmentedControl } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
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
import { selectLocalizedReleaseNotes } from "./release-notes";
import {
  formatBusyBotsNotice,
  localizeServerUpdateMessage,
  resolveServerUpdateMilestone,
} from "./server-update-message";
import { SectionLabel, SettingsGroup, SettingsRow } from "./SettingsUi";

export interface UpdatesSectionProps {
  api?: WorkspaceApi | null;
  locale: Locale;
  isHostedWeb: boolean;
  isEnterprise: boolean;
  serverUrl?: string;
  serverInstanceVersion?: string;
  bridge?: HostBridge;
}

const UPDATE_ROW_CLASS =
  "py-1.5 [overflow-wrap:anywhere] @max-[360px]:flex-col @max-[360px]:items-start @max-[360px]:gap-2";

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

const CONFIRM_RESET_MS = 3_000;

function ConfirmActionButton({
  label,
  confirmLabel,
  pending = false,
  disabled = false,
  onConfirm,
}: {
  label: string;
  confirmLabel: string;
  pending?: boolean;
  disabled?: boolean;
  onConfirm: () => void;
}) {
  const [armed, setArmed] = useState(false);

  useEffect(() => {
    if (!armed) return;
    const timer = window.setTimeout(() => setArmed(false), CONFIRM_RESET_MS);
    return () => window.clearTimeout(timer);
  }, [armed]);

  const confirming = armed && !pending && !disabled;
  return (
    <Button
      size="xs"
      variant={confirming ? "danger" : "secondary"}
      loading={pending}
      disabled={pending || disabled}
      data-confirming={confirming || undefined}
      onClick={() => {
        if (pending || disabled) return;
        if (!armed) {
          setArmed(true);
          return;
        }
        setArmed(false);
        onConfirm();
      }}
    >
      {confirming ? confirmLabel : label}
    </Button>
  );
}

function serverAddress(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return "";
  }
}

export function UpdatesSection({
  api = null,
  locale,
  isHostedWeb,
  isEnterprise,
  serverUrl,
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
  const [stoppingBotId, setStoppingBotId] = useState<string | null>(null);
  const [serverUpdating, setServerUpdating] = useState(false);
  const [serverStartedAt, setServerStartedAt] = useState<number | null>(null);
  const [elapsedSeconds, setElapsedSeconds] = useState<number>(0);
  const [channelSaving, setChannelSaving] = useState(false);
  const [localTrack, setLocalTrack] = useState<"stable" | "beta">("stable");
  const [serverChannel, setServerChannel] = useState<"stable" | "beta" | null>(null);
  const [checking, setChecking] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [downloadedVersion, setDownloadedVersion] = useState<string | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<DesktopUpdateChangedEvent | null>(null);
  const [lastCheck, setLastCheck] = useState<DesktopUpdateCheckView | null>(null);
  const [cliReconcile, setCliReconcile] = useState<CliVersionReconcileStatusView | null>(null);
  const [reconcilingCli, setReconcilingCli] = useState(false);
  const [cliSyncedNotice, setCliSyncedNotice] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const effectiveChannel: "stable" | "beta" = serverChannel ?? localTrack;
  const checkResult = lastCheck?.track === effectiveChannel ? lastCheck : null;
  const desktopVersion = status?.currentVersion ?? lastCheck?.currentVersion;
  const serverHost = serverUrl ? serverAddress(serverUrl) : isHostedWeb ? window.location.host : "";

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
    if (!isServerUpdating) {
      setServerStartedAt(null);
      setElapsedSeconds(0);
      return;
    }
    const started = serverStartedAt ?? Date.now();
    if (serverStartedAt === null) {
      setServerStartedAt(started);
    }
    const tick = window.setInterval(() => {
      setElapsedSeconds(Math.max(0, Math.floor((Date.now() - started) / 1000)));
    }, 1_000);
    return () => window.clearInterval(tick);
  }, [isServerUpdating, serverStartedAt]);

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
    !isHostedWeb && desktopVersion && sysVersion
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
    desktopVersion &&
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
      setServerStartedAt(Date.now());
      setElapsedSeconds(0);
      setServerUpdate(next);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setServerUpdating(false);
    }
  };

  const handleStopBusyBot = async (botId: string) => {
    if (!api?.stopBot) return;
    setStoppingBotId(botId);
    setError(null);
    try {
      await api.stopBot(botId);
      const latestBusy = await (api.getBusyBots?.().catch(() => null) ?? Promise.resolve(null));
      if (latestBusy) setBusyBots(latestBusy.bots ?? []);
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setStoppingBotId(null);
    }
  };

  const handleCheck = async () => {
    if (!bridge.desktopUpdateCheck) return;
    setChecking(true);
    setLastCheck(null);
    setError(null);
    try {
      const [res] = await Promise.all([
        bridge.desktopUpdateCheck(effectiveChannel),
        refreshServerState(),
      ]);
      setLastCheck(res);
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
  const rawActiveMessage = serverUpdate?.message ?? serverUpdate?.request?.message ?? null;
  const activeMessage = localizeServerUpdateMessage(rawActiveMessage, locale);
  const serverProgress = resolveServerUpdateMilestone(activePhase, rawActiveMessage, locale);
  const agentOnline = serverUpdate?.updaterAvailable ?? serverUpdate?.agentAvailable ?? false;

  const showDesktopDetails = checkResult && (checkResult.failureKind || checkResult.available);
  const desktopStatus = checking
    ? t("settingsUpdatesDesktopChecking")
    : checkResult
      ? t("updatesDesktopUpToDate")
      : t("settingsUpdatesDesktopUnchecked");
  const serverError = serverUpdate?.status === "error" || serverUpdate?.request?.status === "error";
  const serverMatches =
    compatibility === "compatible" && !serverReconnecting && !isServerUpdating && !serverError;
  const matchLabel = serverMatches && desktopVersion && (
    <>
      <CheckCircle2 size={14} className="shrink-0" aria-hidden="true" />
      {translateVars(locale, "settingsUpdatesServerMatch", {
        version: desktopVersion.replace(/^v/, ""),
      })}
    </>
  );
  const serverControls = (
    <div className="flex flex-wrap items-center justify-between gap-2">
      {serverUpdate && (
        <span className="text-caption text-[var(--text-secondary)]">
          {agentOnline
            ? t("settingsUpdatesServerAgentOnline")
            : t("settingsUpdatesServerAgentOffline")}
          {serverUpdate.request ? ` · ${serverUpdate.request.status}` : ""}
        </span>
      )}
      {isEnterprise ? (
        <Badge tone="enterprise">{t("settingsUpdatesEnterpriseReadonly")}</Badge>
      ) : api?.triggerSystemUpdate && !isServerUpdating ? (
        <div className="flex flex-wrap items-center gap-1.5">
          {busyBots.length > 0 && api.stopBot && (
            <ConfirmActionButton
              label={`${t("updatesStopBotPrefix")} ${busyBots[0].name}`}
              confirmLabel={t("updatesClickAgainToConfirm")}
              pending={stoppingBotId === busyBots[0].botId}
              disabled={stoppingBotId !== null}
              onConfirm={() => void handleStopBusyBot(busyBots[0].botId)}
            />
          )}
          <ConfirmActionButton
            label={t("settingsUpdatesServerTriggerBtn")}
            confirmLabel={t("updatesClickAgainToConfirm")}
            pending={serverUpdating}
            disabled={(!!serverUpdate && !agentOnline) || busyBots.length > 0}
            onConfirm={() => void handleTriggerServerUpdate()}
          />
        </div>
      ) : null}
    </div>
  );

  return (
    <div className="@container space-y-3" data-testid="settings-updates-panel">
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

      {(!isEnterprise || !isHostedWeb) && (
        <section className="pt-2">
          <SectionLabel>{t("settingsUpdatesTitle")}</SectionLabel>
          <SettingsGroup className="border-0">
            {!isEnterprise && (
              <div data-testid="settings-update-channel-row">
                <SettingsRow
                  className={UPDATE_ROW_CLASS}
                  title={t("settingsUpdatesChannelTitle")}
                  description={
                    effectiveChannel === "beta"
                      ? t("settingsUpdatesChannelBetaDesc")
                      : t("settingsUpdatesChannelStableDesc")
                  }
                  control={
                    <SegmentedControl<"stable" | "beta">
                      ariaLabel={t("settingsUpdatesChannelTitle")}
                      className="w-32 shadow-none"
                      fullWidth
                      size="xs"
                      value={effectiveChannel}
                      onChange={(val) => void handleChannelChange(val)}
                      options={[
                        { value: "stable", label: t("settingsUpdatesChannelStable") },
                        { value: "beta", label: t("settingsUpdatesChannelBeta") },
                      ]}
                    />
                  }
                />
              </div>
            )}

            {!isHostedWeb && (
              <>
                <SettingsRow
                  className={UPDATE_ROW_CLASS}
                  title={
                    <>
                      {t("settingsUpdatesDesktopTitle")} {desktopVersion?.replace(/^v/, "")}
                    </>
                  }
                  description={
                    !showDesktopDetails && <span role="status">{desktopStatus}</span>
                  }
                  control={
                    <Button
                      size="sm"
                      className="border-transparent px-3 text-[12px] shadow-none"
                      loading={checking}
                      disabled={channelSaving}
                      onClick={() => void handleCheck()}
                    >
                      {t("updatesDesktopCheckBtn")}
                    </Button>
                  }
                />

                {downloadProgress?.phase === "downloading" && (
                  <div className="pb-2 text-micro font-mono text-[var(--text-secondary)]">
                    {(downloadProgress.downloadedBytes / (1024 * 1024)).toFixed(1)} MB
                    {downloadProgress.totalBytes
                      ? ` / ${(downloadProgress.totalBytes / (1024 * 1024)).toFixed(1)} MB (${Math.min(
                          100,
                          Math.round(
                            (downloadProgress.downloadedBytes / downloadProgress.totalBytes) * 100,
                          ),
                        )}%)`
                      : ""}
                  </div>
                )}

                {showDesktopDetails && (
                  <div className="border-t border-[var(--border-hairline)] py-3">
                    {checkResult.failureKind ? (
                      <div role="status" className="flex items-start gap-2 text-caption text-[var(--status-warning-fg)]">
                        <ShieldAlert size={15} className="shrink-0" aria-hidden="true" />
                        <span>
                          {t("updatesDesktopFailurePrefix")} {localizedFailure(checkResult.failureKind)}
                        </span>
                      </div>
                    ) : (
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
                          {(bridge.desktopUpdateDownload || bridge.desktopUpdateInstall) && (
                            <div className="flex flex-wrap items-center gap-1.5">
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
                                  {bridge.desktopUpdateDownload && (
                                    <Button
                                      variant="secondary"
                                      size="xs"
                                      loading={downloading}
                                      leftIcon={<Download strokeWidth={1.75} />}
                                      onClick={() => void handleDownload()}
                                    >
                                      {t("updatesDesktopDownloadBtn")}
                                    </Button>
                                  )}
                                  {bridge.desktopUpdateInstall && (
                                    <Button
                                      variant="primary"
                                      size="xs"
                                      loading={installing}
                                      onClick={() => void handleInstall()}
                                    >
                                      {t("updatesDesktopInstallBtn")}
                                    </Button>
                                  )}
                                </>
                              )}
                            </div>
                          )}
                        </div>
                        {checkResult.notes && (() => {
                          const localizedNotes = selectLocalizedReleaseNotes(
                            checkResult.notes,
                            locale,
                          );
                          if (!localizedNotes) return null;
                          return (
                            <details
                              className="group pt-1"
                              data-testid="desktop-release-notes-details"
                            >
                              <summary className="flex cursor-pointer list-none items-center gap-1.5 text-micro text-[var(--text-secondary)] hover:text-[var(--text-primary)] [&::-webkit-details-marker]:hidden">
                                <span>{t("updatesDesktopNotesTitle")}</span>
                                <ChevronDown
                                  size={14}
                                  className="shrink-0 transition-transform group-open:rotate-180"
                                  aria-hidden="true"
                                />
                              </summary>
                              <div className="pt-2">
                                <MarkdownText
                                  content={localizedNotes}
                                  compact
                                  className="max-h-[220px] overflow-auto"
                                />
                                {checkResult.notesTruncated && (
                                  <div className="mt-1 text-micro text-[var(--text-tertiary)]">
                                    {t("updatesDesktopNotesTruncated")}
                                  </div>
                                )}
                              </div>
                            </details>
                          );
                        })()}
                      </div>
                    )}
                  </div>
                )}
              </>
            )}
          </SettingsGroup>
        </section>
      )}

      <section className="pt-4 first:pt-2">
        <SectionLabel>{t("settingsUpdatesServerSection")}</SectionLabel>
        <SettingsGroup testId="settings-server-update-card" className="border-0 py-2.5">
          <div className="flex items-start gap-3 text-[var(--text-secondary)]">
            <Server size={16} strokeWidth={1.75} className="mt-0.5 shrink-0" aria-hidden="true" />
            <div className="min-w-0 flex-1 text-[12px] leading-[17px] [overflow-wrap:anywhere]">
              <div className="text-[13px] font-semibold leading-[18px] text-[var(--text-primary)]">
                {t("settingsUpdatesServerTitle")} {serverCurrentVersion?.replace(/^v/, "")}
              </div>
              {serverHost && <div className="mt-0.5">{serverHost}</div>}
              {matchLabel && !isEnterprise && (serverUpdate || api?.triggerSystemUpdate) ? (
                <details className="group mt-2">
                  <summary className="flex cursor-pointer list-none items-center gap-1.5 hover:text-[var(--text-primary)] [&::-webkit-details-marker]:hidden">
                    {matchLabel}
                    <ChevronDown
                      size={14}
                      className="ml-auto shrink-0 group-open:rotate-180"
                      aria-hidden="true"
                    />
                  </summary>
                  <div className="pt-2">{serverControls}</div>
                </details>
              ) : (
                <div className="mt-2 space-y-2">
                  {matchLabel && <div className="flex items-center gap-1.5">{matchLabel}</div>}
                  {serverReconnecting && !isServerUpdating && <div>{t("reconnecting")}</div>}
                  {serverTarget && !isServerUpdating && (
                    <div>{t("settingsUpdatesServerTargetAvailable")} {serverTarget}</div>
                  )}
                  {serverControls}
                </div>
              )}
              {busyBots.length > 0 && !isServerUpdating && (
                <div className="mt-2 text-[var(--status-warning-fg)]">
                  {formatBusyBotsNotice(
                    busyBots.map((b) => b.name),
                    locale,
                  )}
                </div>
              )}
            </div>
          </div>

          {!isServerUpdating && serverError && activeMessage && (
            <div
              role="alert"
              className="mt-2.5 flex items-start gap-2 border-t border-[var(--border-hairline)] pt-2.5 text-caption text-[var(--status-danger-fg)]"
            >
              <ShieldAlert size={15} className="shrink-0" aria-hidden="true" />
              <span className="[overflow-wrap:anywhere]">{activeMessage}</span>
            </div>
          )}

          {isServerUpdating && (
            <div
              className="mt-2.5 pt-2.5 border-t border-[var(--border-hairline)] space-y-2.5"
              data-testid="server-update-progress"
              aria-live="polite"
            >
              <div className="flex items-center justify-between gap-2 text-micro font-medium text-[var(--text-tertiary)]">
                <span
                  className={
                    serverProgress.rollingBack
                      ? "text-[var(--status-warning-fg)]"
                      : "text-[var(--accent)]"
                  }
                >
                  {serverProgress.rollingBack
                    ? t("updatesRecoveringSafely")
                    : serverProgress.step === null
                      ? t("updatesLiveProgress")
                      : translateVars(locale, "updatesStepProgress", {
                          current: String(Math.min(serverProgress.step + 1, 5)),
                          total: "5",
                        })}
                </span>
                {serverStartedAt !== null && (
                  <span className="tabular-nums">
                    {Math.floor(elapsedSeconds / 60)}:
                    {String(elapsedSeconds % 60).padStart(2, "0")} {t("updatesElapsed")}
                  </span>
                )}
              </div>
              <div className="flex gap-1" aria-hidden="true">
                {UPDATE_STEP_KEYS.map((stepKey, idx) => (
                  <div
                    key={stepKey}
                    className={`h-1 flex-1 rounded-full ${
                      serverProgress.step !== null && idx <= serverProgress.step
                        ? "bg-[var(--accent)]"
                        : "bg-[var(--border-hairline)]"
                    } ${serverProgress.step === idx ? "animate-pulse" : ""}`}
                  />
                ))}
              </div>
              <div className="flex items-center gap-2 text-caption font-medium text-[var(--text-primary)]">
                <LoaderCircle className="w-3.5 h-3.5 shrink-0 animate-spin" strokeWidth={1.75} />
                <span>
                  {serverReconnecting
                    ? t("settingsUpdatesServerReconnecting")
                    : serverProgress.title}
                </span>
              </div>
              {activeMessage && activeMessage !== serverProgress.title && (
                <div className="text-micro text-[var(--text-secondary)] [overflow-wrap:anywhere]">
                  {activeMessage}
                </div>
              )}
              {!serverProgress.rollingBack && (
                <div className="flex flex-wrap gap-3 text-micro text-[var(--text-tertiary)]">
                  {UPDATE_STEP_KEYS.map((stepKey, idx) => {
                    const done = serverProgress.step !== null && idx < serverProgress.step;
                    const active = serverProgress.step === idx;
                    return (
                      <span
                        key={stepKey}
                        className={`inline-flex items-center gap-1 ${
                          active ? "font-medium text-[var(--text-primary)]" : ""
                        }`}
                      >
                        {done && (
                          <Check
                            className="w-3 h-3 shrink-0 text-[var(--status-success-fg)]"
                            strokeWidth={2}
                            aria-hidden="true"
                          />
                        )}
                        {t(stepKey)}
                      </span>
                    );
                  })}
                </div>
              )}
              <div className="flex items-center gap-1.5 text-micro text-[var(--text-tertiary)]">
                {serverReconnecting ? (
                  <Wifi className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} aria-hidden="true" />
                ) : (
                  <ShieldCheck
                    className="w-3.5 h-3.5 shrink-0"
                    strokeWidth={1.75}
                    aria-hidden="true"
                  />
                )}
                <span>
                  {serverReconnecting
                    ? t("reconnecting")
                    : serverUpdate?.safeToCloseDesktop
                      ? t("settingsUpdatesServerSafeToClose")
                      : t("updatesKeepScreenOpen")}
                </span>
              </div>
            </div>
          )}
        </SettingsGroup>
      </section>
    </div>
  );
}
