import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  Check,
  CheckCircle2,
  CircleCheck,
  Download,
  LoaderCircle,
  Server,
  ShieldAlert,
  ShieldCheck,
  TriangleAlert,
  Wifi,
} from "lucide-react";
import { Badge, Banner, Button } from "../../components/ui";
import type { AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import {
  formatDesktopError,
  hostBridge,
  type CliVersionReconcileStatusView,
  type HostBridge,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { BusyBotEntry, ServerUpdateView, SystemVersionView } from "../../lib/types";
import { botSeatCompatibility, compareBotSeatVersions } from "../../lib/version-compatibility";
import {
  checkDesktopUpdate,
  clientUpdateFailure,
  localizeDesktopUpdateMessage,
  requestDesktopUpdateRestart,
  translator,
  useDesktopUpdateSnapshot,
  type Translator,
} from "../updates/desktopUpdate";
import { ReleaseNotesButton } from "./ReleaseNotesDialog";
import { localizeServerUpdateMessage, resolveServerUpdateMilestone } from "./server-update-message";
import { settingsPrimaryButton, settingsSecondaryButton } from "./settingsButtons";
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

const UPDATE_STEP_KEYS: readonly AppMessageKey[] = [
  "serverUpdStepPrepare",
  "serverUpdStepDownload",
  "serverUpdStepBackup",
  "serverUpdStepRestart",
  "serverUpdStepVerify",
] as const;

const CONFIRM_RESET_MS = 3_000;
const BUSY_POLL_MS = 2_000;

function LoadingSpinner() {
  return <LoaderCircle aria-hidden className="size-3.5 animate-spin motion-reduce:animate-none" />;
}

/** A button that asks for a second click within 3 s before it acts. */
function ConfirmButton({
  label,
  pendingLabel,
  pending = false,
  disabled = false,
  onConfirm,
  t,
}: {
  label: string;
  pendingLabel?: string;
  pending?: boolean;
  disabled?: boolean;
  onConfirm: () => void;
  t: Translator;
}) {
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    if (!armed) return;
    const reset = window.setTimeout(() => setArmed(false), CONFIRM_RESET_MS);
    return () => window.clearTimeout(reset);
  }, [armed]);
  const confirming = armed && !pending && !disabled;
  return (
    <button
      aria-label={confirming ? t("serverUpdConfirmAria", { label }) : label}
      className={cn(
        settingsSecondaryButton,
        confirming && "bg-[var(--status-danger-bg)] text-[var(--status-danger-fg)]",
      )}
      data-confirming={confirming || undefined}
      disabled={pending || disabled}
      onClick={() => {
        if (pending || disabled) return;
        if (!armed) return setArmed(true);
        setArmed(false);
        onConfirm();
      }}
      type="button"
    >
      {pending && pendingLabel ? pendingLabel : confirming ? t("serverUpdConfirm") : label}
    </button>
  );
}

function serverAddress(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return "";
  }
}

/** "Scout is still working" / "Scout, Orion and Nova are still working"; separators follow the locale. */
function stillWorking(names: readonly string[], t: Translator): string {
  const known = names.map((name) => name.trim()).filter(Boolean);
  const list =
    known.length < 2
      ? (known[0] ?? "")
      : t("serverUpdNamesAnd", {
          names: known.slice(0, -1).join(t("serverUpdNameSeparator")),
          last: known[known.length - 1] ?? "",
        });
  return known.length < 2
    ? t("serverUpdStillWorkingOne", { names: list })
    : t("serverUpdStillWorkingMany", { names: list });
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
  const t = translator(locale);
  const { snapshot: clientUpdate, setSnapshot: setClientUpdate } = useDesktopUpdateSnapshot(
    bridge,
    !isHostedWeb,
  );

  const [sysVersion, setSysVersion] = useState<SystemVersionView | null>(null);
  const [serverUpdate, setServerUpdate] = useState<ServerUpdateView | null>(null);
  const [serverLoading, setServerLoading] = useState(Boolean(api));
  const [serverReconnecting, setServerReconnecting] = useState(false);
  const [serverObservedAt, setServerObservedAt] = useState<number | null>(null);
  const [serverStartedAt, setServerStartedAt] = useState<number | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [busyBots, setBusyBots] = useState<BusyBotEntry[]>([]);
  const [starting, setStarting] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [serverError, setServerError] = useState<string | null>(null);
  const [channelSaving, setChannelSaving] = useState(false);
  const [serverChannel, setServerChannel] = useState<"stable" | "beta" | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [cliReconcile, setCliReconcile] = useState<CliVersionReconcileStatusView | null>(null);
  const [reconcilingCli, setReconcilingCli] = useState(false);
  const [cliSyncedNotice, setCliSyncedNotice] = useState(false);
  const syncedServerChannelRef = useRef<"stable" | "beta" | null>(null);

  const clientVersion = clientUpdate?.currentVersion ?? null;
  const effectiveChannel: "stable" | "beta" =
    serverChannel ?? (clientUpdate?.track === "beta" ? "beta" : "stable");
  const serverHost = serverUrl ? serverAddress(serverUrl) : isHostedWeb ? window.location.host : "";

  // Keep the local desktop update track aligned with the connected server channel
  // so background and manual checks use the same track shown in Settings.
  useEffect(() => {
    if (isHostedWeb || !serverChannel || !clientUpdate || channelSaving) return;
    if (clientUpdate.track === serverChannel) {
      syncedServerChannelRef.current = serverChannel;
      return;
    }
    if (syncedServerChannelRef.current === serverChannel) return;
    syncedServerChannelRef.current = serverChannel;
    void bridge
      .desktopUpdateSetTrack?.(serverChannel)
      .then((track) => {
        setClientUpdate((current) => (current ? { ...current, track } : current));
      })
      .catch(() => {
        syncedServerChannelRef.current = null;
      });
  }, [bridge, channelSaving, clientUpdate, isHostedWeb, serverChannel, setClientUpdate]);

  const refreshServer = useCallback(async () => {
    if (!api) return;
    const [ver, srvUpd, ch] = await Promise.all([
      api.getSystemVersion?.().catch(() => null) ?? Promise.resolve(null),
      api.getSystemUpdate?.().catch(() => null) ?? Promise.resolve(null),
      api.getUpdateChannel?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    setServerLoading(false);
    if (!ver && !srvUpd) {
      setServerReconnecting(true);
      return;
    }
    setServerReconnecting(false);
    setServerObservedAt(Date.now());
    if (ver) {
      setSysVersion(ver);
      if (ver.updateChannel === "beta" || ver.updateChannel === "stable") {
        setServerChannel(ver.updateChannel);
      }
    }
    if (srvUpd) setServerUpdate(srvUpd);
    if (ch) setServerChannel(ch.channel);
  }, [api]);

  const refreshBusy = useCallback(async () => {
    const next = await (api?.getBusyBots?.().catch(() => null) ?? Promise.resolve(null));
    if (next) setBusyBots(next.bots ?? []);
    return next?.bots ?? [];
  }, [api]);

  useEffect(() => {
    if (isHostedWeb) return;
    let active = true;
    void bridge
      .localDeployCliReconcileStatus?.()
      .then((res) => {
        if (active) setCliReconcile(res);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [bridge, isHostedWeb]);

  useEffect(() => {
    if (!api) return;
    void refreshServer();
  }, [api, refreshServer]);

  const serverUpdating =
    serverUpdate?.status === "updating" ||
    serverUpdate?.request?.status === "queued" ||
    serverUpdate?.request?.status === "running";

  useEffect(() => {
    if (!api) return;
    const interval = window.setInterval(
      () => void refreshServer(),
      serverUpdating ? 1_500 : serverReconnecting ? 5_000 : 60_000,
    );
    return () => window.clearInterval(interval);
  }, [api, serverUpdating, serverReconnecting, refreshServer]);

  useEffect(() => {
    if (!serverUpdating) {
      setServerStartedAt(null);
      return;
    }
    setServerStartedAt((prev) => prev ?? Date.now());
    const tick = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(tick);
  }, [serverUpdating]);

  const serverVersion =
    (sysVersion?.releaseVersion ?? serverUpdate?.currentVersion ?? serverInstanceVersion)?.replace(
      /^v/i,
      "",
    ) || null;

  const compatibility = isHostedWeb
    ? ("compatible" as const)
    : clientVersion
      ? botSeatCompatibility(
          clientVersion,
          sysVersion?.releaseVersion ?? null,
          sysVersion?.apiProtocolVersion ?? null,
          {
            minimumClientVersion: sysVersion?.minimumClientVersion,
            maximumClientVersionExclusive: sysVersion?.maximumClientVersionExclusive,
            recommendedClientVersion: sysVersion?.recommendedClientVersion,
          },
        )
      : null;

  // The server stack follows the desktop: a newer desktop moves the server to its version.
  const serverTarget =
    clientVersion &&
    (compatibility === "server-update-required" ||
      (compatibility === "update-recommended" &&
        sysVersion?.releaseVersion &&
        (compareBotSeatVersions(clientVersion, sysVersion.releaseVersion) ?? 0) > 0))
      ? clientVersion
      : null;
  const serverNeedsUpdate =
    !serverLoading &&
    Boolean(sysVersion || serverUpdate) &&
    (compatibility === "server-update-required" || serverTarget !== null);

  const pending = serverNeedsUpdate && !serverUpdating;
  useEffect(() => {
    if (!pending || isEnterprise) return;
    void refreshBusy();
    const interval = window.setInterval(() => void refreshBusy(), BUSY_POLL_MS);
    return () => window.clearInterval(interval);
  }, [pending, isEnterprise, refreshBusy]);

  // ---- Desktop client ----
  const clientStatus = clientUpdate?.status;
  const clientUpdating = clientStatus === "downloading" || clientStatus === "installing";
  const clientNeedsUpdate =
    compatibility === "client-update-required" ||
    ["available", "downloading", "downloaded", "installing"].includes(clientStatus ?? "");

  const check = async () => {
    setActionError(null);
    setClientUpdate((current) =>
      current ? { ...current, status: "checking", message: null } : current,
    );
    try {
      const targetTrack = serverChannel ?? undefined;
      if (targetTrack && clientUpdate && clientUpdate.track !== targetTrack) {
        const track = await bridge.desktopUpdateSetTrack?.(targetTrack);
        if (track) {
          syncedServerChannelRef.current = track;
          setClientUpdate((current) => (current ? { ...current, track } : current));
        }
      }
      const next = await checkDesktopUpdate(bridge, targetTrack);
      if (next) setClientUpdate(next);
      await refreshServer();
    } catch (error) {
      const message = formatDesktopError(error) || t("updatesCheckFailed");
      setActionError(localizeDesktopUpdateMessage(message, locale) ?? message);
    }
  };

  const updateClient = async () => {
    setActionError(null);
    try {
      if (clientUpdate?.status === "downloaded") {
        requestDesktopUpdateRestart(clientUpdate);
        return;
      }
      if (clientUpdating) return;
      const targetTrack = serverChannel ?? undefined;
      let next = clientUpdate;
      if (next?.status !== "available" || (targetTrack && next.track !== targetTrack)) {
        if (targetTrack && next && next.track !== targetTrack) {
          const track = await bridge.desktopUpdateSetTrack?.(targetTrack);
          if (track) {
            syncedServerChannelRef.current = track;
            setClientUpdate((current) => (current ? { ...current, track } : current));
          }
        }
        next = (await checkDesktopUpdate(bridge, targetTrack)) ?? next;
        if (next) setClientUpdate(next);
      }
      if (next?.status === "available" && bridge.desktopUpdateDownload) {
        await bridge.desktopUpdateDownload(targetTrack);
      } else {
        throw new Error(t("updatesNoNewerRelease"));
      }
    } catch (error) {
      const message = formatDesktopError(error) || t("updatesOpenClientFailed");
      setActionError(localizeDesktopUpdateMessage(message, locale) ?? message);
    }
  };

  const handleChannelChange = async (channel: "stable" | "beta") => {
    const desktopMatches = isHostedWeb || !clientUpdate || clientUpdate.track === channel;
    if (channelSaving || (channel === effectiveChannel && desktopMatches)) return;
    setChannelSaving(true);
    setActionError(null);
    try {
      const [, desktopTrack] = await Promise.all([
        !isEnterprise ? api?.putUpdateChannel?.(channel) : Promise.resolve(),
        !isHostedWeb ? bridge.desktopUpdateSetTrack?.(channel) : Promise.resolve(undefined),
      ]);
      syncedServerChannelRef.current = channel;
      setServerChannel(channel);
      if (desktopTrack) {
        setClientUpdate((current) => (current ? { ...current, track: desktopTrack } : current));
      }
      await refreshServer();
    } catch {
      setActionError(t("updatesChannelFailed"));
      void refreshServer();
    } finally {
      setChannelSaving(false);
    }
  };

  const handleReconcileCli = async () => {
    if (!bridge.localDeployReconcileCli) return;
    setReconcilingCli(true);
    setActionError(null);
    setCliSyncedNotice(false);
    try {
      await bridge.localDeployReconcileCli();
      setCliSyncedNotice(true);
      const next = await bridge.localDeployCliReconcileStatus?.().catch(() => null);
      if (next) setCliReconcile(next);
    } catch (err) {
      setActionError(formatDesktopError(err));
    } finally {
      setReconcilingCli(false);
    }
  };

  const mismatchMessage = isHostedWeb
    ? null
    : compatibility === "server-update-required"
      ? t("updatesMismatchServerRequired", { server: serverVersion ?? "", desktop: clientVersion ?? "" })
      : compatibility === "client-update-required"
        ? t("updatesMismatchClientRequired", { desktop: clientVersion ?? "", server: serverVersion ?? "" })
        : compatibility === "unknown" && !serverLoading && api
          ? t("updatesMismatchUnknown")
          : null;

  const clientDescription =
    clientStatus === "available"
      ? t("updatesDesktopAvailable", { version: clientUpdate?.latestVersion ?? "" })
      : clientStatus === "up-to-date"
        ? (localizeDesktopUpdateMessage(clientUpdate?.message, locale) ?? t("updatesDesktopRowUpToDate"))
        : clientStatus === "downloading" || clientStatus === "downloaded" || clientStatus === "installing"
          ? (localizeDesktopUpdateMessage(clientUpdate?.message, locale) ??
            (clientStatus === "downloaded"
              ? t("clientUpdateRestartToUpdate")
              : t("clientUpdateCardDownloading")))
          : clientStatus === "error" && clientUpdate
            ? clientUpdateFailure(clientUpdate, locale)
            : t("updatesDesktopIdle");

  // ---- Connected server ----
  const serverStatusError = serverUpdate?.status === "error" || serverUpdate?.request?.status === "error";
  const updaterAvailable = serverUpdate?.updaterAvailable ?? serverUpdate?.agentAvailable ?? false;
  const updating = starting || serverUpdating;
  const state =
    !api || serverLoading
      ? "loading"
      : updating
        ? "updating"
        : serverReconnecting ||
            !serverVersion ||
            compatibility === "unknown" ||
            (serverNeedsUpdate && !updaterAvailable) ||
            (!serverNeedsUpdate && serverStatusError)
          ? "unavailable"
          : !serverNeedsUpdate
            ? "up-to-date"
            : busyBots.length > 0
              ? "busy"
              : "ready";
  const stopTarget = state === "busy" ? busyBots[0] : undefined;

  const updateServer = async () => {
    if (!api?.triggerSystemUpdate || !serverTarget) return;
    setServerError(null);
    setStarting(true);
    try {
      // The busy list can lag the server by a poll; never start over a turn that just began.
      if ((await refreshBusy()).length > 0) return;
      const next = await api.triggerSystemUpdate(serverTarget);
      setServerStartedAt(Date.now());
      setServerUpdate(next);
      await refreshServer();
    } catch (cause) {
      const message = formatDesktopError(cause);
      setServerError(localizeServerUpdateMessage(message, locale) ?? t("serverUpdFailed"));
    } finally {
      setStarting(false);
    }
  };

  const stopBot = async (botId: string) => {
    if (!api?.stopBot) return;
    setStopping(true);
    try {
      await api.stopBot(botId).catch(() => undefined);
      await refreshBusy();
    } finally {
      setStopping(false);
    }
  };

  const rawServerMessage = serverUpdate?.message ?? serverUpdate?.request?.message ?? null;
  const failure = serverError ?? (serverStatusError ? rawServerMessage : null);
  const failureText = failure ? (localizeServerUpdateMessage(failure, locale) ?? failure) : null;
  const extraCopy: ReactNode =
    state === "loading" ? (
      t("serverUpdChecking")
    ) : state === "busy" ? (
      t("serverUpdBusy", { status: stillWorking(busyBots.map((bot) => bot.name), t) })
    ) : state === "updating" ? (
      (localizeServerUpdateMessage(rawServerMessage, locale) ?? t("serverUpdUpdating"))
    ) : state === "unavailable" ? (
      serverReconnecting ? (
        t("serverUpdUnreachable")
      ) : (
        (localizeServerUpdateMessage(rawServerMessage, locale) ?? t("serverUpdUnverified"))
      )
    ) : failure && state !== "up-to-date" ? (
      <>
        {t("serverUpdFailed")}
        <span className="block text-[var(--text-tertiary)]">{failureText}</span>
      </>
    ) : state === "ready" && serverTarget ? (
      t("serverUpdTargetAvailable", { version: serverTarget })
    ) : null;

  const progress = resolveServerUpdateMilestone(
    starting ? "checking" : (serverUpdate?.phase ?? serverUpdate?.request?.phase ?? null),
    rawServerMessage,
    locale,
  );
  const elapsed =
    serverStartedAt === null ? null : Math.max(0, Math.floor((now - serverStartedAt) / 1000));

  return (
    <div className="@container" data-testid="settings-updates-panel">
      {mismatchMessage ? (
        <Banner
          tone="warning"
          role="alert"
          icon={<TriangleAlert className="size-4" />}
          className="mb-6 text-[12.5px]"
          data-testid="settings-updates-mismatch"
        >
          {mismatchMessage}
        </Banner>
      ) : null}

      {compatibility === "update-recommended" && !isHostedWeb ? (
        <p className="mb-4 px-2 text-[12.5px] text-[var(--text-secondary)]">
          {serverNeedsUpdate ? t("updatesRecommendedServer") : t("updatesRecommendedClient")}{" "}
          <a
            className="text-[var(--accent-text)] hover:underline"
            href={serverNeedsUpdate ? "#server-update" : "#update-status"}
            onClick={(event) => {
              event.preventDefault();
              document
                .querySelector(`[data-settings-anchor="${serverNeedsUpdate ? "server-update" : "update-status"}"]`)
                ?.scrollIntoView({ behavior: "smooth", block: "center" });
            }}
          >
            {t("updatesViewUpdate")}
          </a>
        </p>
      ) : null}

      {!isHostedWeb && cliReconcile?.needsReconcile && (
        <Banner tone="warning" icon={<ShieldAlert strokeWidth={1.75} />} className="mb-4">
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
        <Banner tone="success" icon={<CheckCircle2 strokeWidth={1.75} />} className="mb-4">
          {t("updatesCliSynced")}
        </Banner>
      )}

      {(!isEnterprise || !isHostedWeb) && (
        <>
          <SectionLabel>{t("updatesSectionTitle")}</SectionLabel>
          <SettingsGroup>
            {!isEnterprise && (
              <div data-testid="settings-update-channel-row" data-settings-anchor="update-channel">
                <SettingsRow
                  className={UPDATE_ROW_CLASS}
                  title={t("updatesChannelTitle")}
                  description={
                    effectiveChannel === "beta"
                      ? t("updatesChannelBetaDesc")
                      : t("updatesChannelStableDesc")
                  }
                  control={
                    <div className="flex gap-1 rounded-lg bg-[var(--bg-surface-subtle,rgba(0,0,0,0.05))] p-0.5">
                      {(["stable", "beta"] as const).map((channel) => (
                        <button
                          key={channel}
                          type="button"
                          disabled={channelSaving || serverLoading}
                          onClick={() => void handleChannelChange(channel)}
                          className={cn(
                            "rounded-md px-3 py-1 text-[12px] font-medium transition-colors",
                            effectiveChannel === channel
                              ? "bg-[var(--bg-surface-card)] text-[var(--text-primary)] shadow-sm"
                              : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]",
                          )}
                          aria-pressed={effectiveChannel === channel}
                        >
                          {channel === "stable" ? t("updatesChannelStable") : t("updatesChannelBeta")}
                        </button>
                      ))}
                    </div>
                  }
                />
              </div>
            )}
            {!isHostedWeb && (
              <div data-settings-anchor="update-status" data-testid="settings-desktop-update-row">
                <SettingsRow
                  className={UPDATE_ROW_CLASS}
                  title={t("updatesDesktopRowTitle", { version: clientVersion ?? "" })}
                  description={<span role="status">{clientDescription}</span>}
                  control={
                    clientNeedsUpdate ? (
                      <div className="flex items-center gap-2">
                        {clientUpdate?.latestVersion ? (
                          <ReleaseNotesButton
                            bridge={bridge}
                            locale={locale}
                            version={clientUpdate.latestVersion}
                          />
                        ) : null}
                        <button
                          className={settingsPrimaryButton}
                          disabled={clientUpdating}
                          onClick={() => void updateClient()}
                          type="button"
                        >
                          {clientUpdating ? <LoadingSpinner /> : null}
                          {clientStatus === "downloaded"
                            ? t("clientUpdateRestartToUpdate")
                            : clientStatus === "downloading"
                              ? t("updatesDesktopDownloadingPercent", {
                                  percent: Math.round(clientUpdate?.progress ?? 0),
                                })
                              : clientStatus === "installing"
                                ? t("clientUpdateRestarting")
                                : t("updatesDesktopUpdateBtn")}
                        </button>
                      </div>
                    ) : (
                      <button
                        className={settingsSecondaryButton}
                        disabled={clientStatus === "checking"}
                        onClick={() => void check()}
                        type="button"
                      >
                        {clientStatus === "checking" ? <LoadingSpinner /> : null}
                        {clientStatus === "checking" ? t("updatesChecking") : t("updatesCheckBtn")}
                      </button>
                    )
                  }
                />
              </div>
            )}
          </SettingsGroup>
          {actionError ? (
            <p className="mt-3 px-2 text-[12.5px] text-[var(--status-danger-fg)]" role="alert">
              {actionError}
            </p>
          ) : null}
        </>
      )}

      <SectionLabel>{t("serverUpdSection")}</SectionLabel>
      <SettingsGroup testId="settings-server-update-card">
        <div className="min-h-[52px] py-2" data-settings-anchor="server-update" data-update-state={state}>
          <div className="flex flex-wrap items-center gap-3">
            <Server aria-hidden className="mt-1 size-4 shrink-0 self-start text-[var(--text-secondary)]" />
            <div className="min-w-0 flex-1 [overflow-wrap:anywhere]">
              <div className="text-[13px] font-medium leading-5 text-[var(--text-primary)]">
                {t("serverUpdTitle", { version: serverVersion ?? t("serverUpdVersionUnknown") })}
              </div>
              {serverHost ? (
                <div className="mt-px text-[12px] leading-4 text-[var(--text-secondary)]">{serverHost}</div>
              ) : null}
              {extraCopy && state !== "updating" ? (
                <div aria-live="polite" className="mt-px max-w-[440px] text-[12px] leading-4 text-[var(--text-secondary)]">
                  {extraCopy}
                </div>
              ) : null}
              {state === "up-to-date" ? (
                <div className="mt-2 flex items-center gap-1.5 text-[12px] text-[var(--text-secondary)]" role="status">
                  <CircleCheck aria-hidden className="size-3.5" />
                  {compatibility === "client-update-required"
                    ? t("serverUpdNeedsDesktop")
                    : compatibility === "update-recommended"
                      ? t("serverUpdNewerThanDesktop")
                      : t("serverUpdMatches", { version: clientVersion ?? serverVersion ?? "" })}
                </div>
              ) : null}
            </div>
            {state === "up-to-date" || state === "updating" ? null : isEnterprise ? (
              <Badge tone="enterprise">{t("settingsUpdatesEnterpriseReadonly")}</Badge>
            ) : (
              <div className="flex shrink-0 items-center gap-2">
                {serverNeedsUpdate && serverTarget ? (
                  <ReleaseNotesButton bridge={bridge} locale={locale} version={serverTarget} />
                ) : null}
                {stopTarget ? (
                  <ConfirmButton
                    key={stopTarget.botId}
                    label={t("serverUpdStop", { name: stopTarget.name })}
                    onConfirm={() => void stopBot(stopTarget.botId)}
                    pending={stopping}
                    t={t}
                  />
                ) : null}
                <ConfirmButton
                  disabled={state !== "ready"}
                  label={t("serverUpdUpdateBtn")}
                  onConfirm={() => void updateServer()}
                  pending={starting}
                  pendingLabel={t("serverUpdUpdatingBtn")}
                  t={t}
                />
              </div>
            )}
          </div>
          {state === "updating" ? (
            <div
              className={cn(
                "mt-3 border-t pt-3",
                progress.rollingBack
                  ? "border-[color-mix(in_srgb,var(--status-warning-dot)_28%,var(--border-hairline))]"
                  : "border-[var(--border-hairline)]",
              )}
              data-server-update-progress=""
              data-testid="server-update-progress"
              aria-live="polite"
            >
              <div className="mb-2.5 flex items-center justify-between gap-3 text-[11px] font-medium text-[var(--text-secondary)]">
                <span className={progress.rollingBack ? "text-[var(--status-warning-fg)]" : "bs-update-card-accent"}>
                  {progress.rollingBack
                    ? t("serverUpdRecovering")
                    : progress.step === null
                      ? t("serverUpdLive")
                      : t("serverUpdStep", { current: Math.min(progress.step + 1, 5), total: 5 })}
                </span>
                {elapsed === null ? null : (
                  <span className="tabular-nums" aria-live="off" aria-label={t("serverUpdElapsedAria")}>
                    {Math.floor(elapsed / 60)}:{String(elapsed % 60).padStart(2, "0")} {t("serverUpdElapsed")}
                  </span>
                )}
              </div>
              <div className="mb-3 flex gap-1" aria-hidden="true">
                {UPDATE_STEP_KEYS.map((key, index) => (
                  <div
                    key={key}
                    className={cn(
                      "h-1 flex-1 rounded-full",
                      progress.step !== null && index <= progress.step
                        ? "bg-[var(--accent)]"
                        : "bg-[var(--border-hairline)]",
                      progress.step === index && "animate-pulse motion-reduce:animate-none",
                    )}
                  />
                ))}
              </div>
              <div className="flex items-center gap-2 text-[13px] font-medium text-[var(--text-primary)]">
                <LoaderCircle
                  className={cn(
                    "size-3.5 shrink-0 animate-spin motion-reduce:animate-none",
                    progress.rollingBack ? "text-[var(--status-warning-fg)]" : "text-[var(--accent-text)]",
                  )}
                />
                {serverReconnecting ? t("serverUpdReconnectingTitle") : progress.title}
              </div>
              {serverReconnecting || rawServerMessage ? (
                <p className="mt-1 text-[12px] leading-4 text-[var(--text-secondary)]">
                  {serverReconnecting
                    ? t("serverUpdLastSeen", { title: progress.title })
                    : localizeServerUpdateMessage(rawServerMessage, locale)}
                </p>
              ) : null}
              {progress.step !== null && !progress.rollingBack ? (
                <ol className="mt-3 flex flex-wrap gap-x-4 gap-y-2 text-[11px]" aria-label={t("serverUpdStages")}>
                  {UPDATE_STEP_KEYS.map((key, index) => (
                    <li
                      key={key}
                      aria-current={index === progress.step ? "step" : undefined}
                      className={cn(
                        "flex items-center gap-1",
                        index === progress.step
                          ? "bs-update-card-accent font-medium"
                          : "text-[var(--text-secondary)]",
                      )}
                    >
                      {index < (progress.step ?? 0) ? (
                        <Check className="size-3 text-[var(--status-success-fg)]" />
                      ) : (
                        <span className="size-1.5 rounded-full bg-current opacity-40" />
                      )}
                      {t(key)}
                    </li>
                  ))}
                </ol>
              ) : null}
              <p className="mt-3 flex items-start gap-1.5 text-[11px] leading-4 text-[var(--text-secondary)]">
                {serverReconnecting ? (
                  <Wifi className="mt-px size-3 shrink-0" />
                ) : (
                  <ShieldCheck className="mt-px size-3 shrink-0" />
                )}
                {serverReconnecting
                  ? serverObservedAt === null
                    ? t("serverUpdReconnectingAuto")
                    : t("serverUpdReconnectingAt", {
                        time: new Date(serverObservedAt).toLocaleTimeString(locale, {
                          hour: "numeric",
                          minute: "2-digit",
                        }),
                      })
                  : serverUpdate?.safeToCloseDesktop
                    ? t("serverUpdSafeToClose")
                    : t("serverUpdKeepOpen")}
              </p>
            </div>
          ) : null}
        </div>
      </SettingsGroup>
    </div>
  );
}
