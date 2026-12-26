import { useEffect, useState } from "react";
import { CheckCircle2, Download, RefreshCw, ShieldAlert } from "lucide-react";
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
import type { ServerUpdateView } from "../../lib/types";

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
  const [serverUpdate, setServerUpdate] = useState<ServerUpdateView | null>(null);
  const [serverUpdating, setServerUpdating] = useState(false);
  const [track, setTrack] = useState<"stable" | "beta">("stable");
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

  useEffect(() => {
    if (isHostedWeb) return;
    let active = true;
    void bridge
      .desktopUpdateStatus?.()
      .then((res) => {
        if (!active) return;
        setStatus(res);
        setTrack(res.track);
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
    let active = true;
    void Promise.all([
      api.getSystemUpdate?.().catch(() => null) ?? Promise.resolve(null),
      api.getUpdateChannel?.().catch(() => null) ?? Promise.resolve(null),
    ]).then(([srvUpd, ch]) => {
      if (!active) return;
      if (srvUpd) setServerUpdate(srvUpd);
      if (ch) setTrack(ch.channel);
    });
    return () => {
      active = false;
    };
  }, [api]);

  const handleTrackChange = async (next: "stable" | "beta") => {
    setTrack(next);
    setError(null);
    try {
      await Promise.all([
        bridge.desktopUpdateSetTrack?.(next),
        !isEnterprise ? api?.putUpdateChannel?.(next) : Promise.resolve(),
      ]);
    } catch (err) {
      setError(formatDesktopError(err));
    }
  };

  const handleTriggerServerUpdate = async () => {
    if (!api?.triggerSystemUpdate || isEnterprise) return;
    setServerUpdating(true);
    setError(null);
    try {
      const next = await api.triggerSystemUpdate();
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
      const res = await bridge.desktopUpdateCheck(track);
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
      const ver = await bridge.desktopUpdateDownload(track);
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
      await bridge.desktopUpdateInstall(track);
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

  return (
    <Card className="p-5 space-y-4" data-testid="settings-updates-panel">
      <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsUpdatesTitle")}</h2>

      {error && (
        <Banner tone="danger" icon={<ShieldAlert strokeWidth={1.75} />}>
          {error}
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
        {!isHostedWeb && (
          <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <div className="text-body-sm font-medium text-[var(--text-primary)]">
                  {t("settingsUpdatesDesktopTitle")}
                </div>
                <div className="text-caption font-mono text-[var(--text-tertiary)]">
                  v{status?.currentVersion ?? "0.1.0"}
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("settingsUpdatesTrackLabel")}
                </span>
                <SegmentedControl<"stable" | "beta">
                  ariaLabel={t("settingsUpdatesTrackLabel")}
                  size="xs"
                  value={track}
                  onChange={(val) => void handleTrackChange(val)}
                  options={[
                    { value: "stable", label: "Stable" },
                    { value: "beta", label: "Beta" },
                  ]}
                />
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

        <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <div className="flex items-center gap-2">
              <span className="text-body-sm font-medium text-[var(--text-primary)]">
                {t("settingsUpdatesServerTitle")}
              </span>
              {serverUpdate ? (
                <Badge
                  tone={serverUpdate.agentAvailable ? "success" : "neutral"}
                  size="sm"
                  dot
                >
                  {serverUpdate.agentAvailable
                    ? t("settingsUpdatesServerAgentOnline")
                    : t("settingsUpdatesServerAgentOffline")}
                </Badge>
              ) : null}
            </div>
            <div className="text-caption font-mono text-[var(--text-tertiary)]">
              {serverUpdate?.currentVersion || serverInstanceVersion}
              {serverUpdate?.request ? ` · ${serverUpdate.request.status}` : ""}
            </div>
          </div>
          {isEnterprise ? (
            <Badge tone="enterprise">{t("settingsUpdatesEnterpriseReadonly")}</Badge>
          ) : api?.triggerSystemUpdate ? (
            <Button
              variant="secondary"
              size="xs"
              loading={serverUpdating}
              disabled={serverUpdate ? !serverUpdate.agentAvailable : false}
              onClick={() => void handleTriggerServerUpdate()}
            >
              {t("settingsUpdatesServerTriggerBtn")}
            </Button>
          ) : null}
        </div>
      </div>
    </Card>
  );
}
