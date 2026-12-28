import { useCallback, useEffect, useRef, useState } from "react";
import { getVersion as getTauriAppVersion } from "@tauri-apps/api/app";
import { AlertTriangle, Check, Copy, Download, RefreshCw } from "lucide-react";
import { Button } from "../components/ui";
import { translate, translateVars, type AppMessageKey } from "../i18n";
import type { WorkspaceApi } from "../lib/api-client";
import type { DesktopUpdateSnapshot, HostBridge } from "../lib/host-bridge";
import {
  checkDesktopUpdate,
  localizeDesktopUpdateMessage,
  requestDesktopUpdateRestart,
  snapshotFromStatus,
} from "../features/updates/desktopUpdate";
import type { Locale } from "../lib/theme";
import type { ServerUpdateView, SystemVersionView } from "../lib/types";
import {
  botSeatCompatibility,
  type BotSeatCompatibilityState,
} from "../lib/version-compatibility";

export interface VersionMismatchBannerProps {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  locale: Locale;
  isHostedWeb: boolean;
  isEnterprise: boolean;
  onOpenUpdates: () => void;
  /** Optional override for tests (otherwise resolved via Tauri app version). */
  clientVersionOverride?: string;
}

export function VersionMismatchBanner(props: VersionMismatchBannerProps) {
  if (props.isHostedWeb || props.isEnterprise || !props.bridge.isDesktop || !props.api) {
    return null;
  }
  return <DesktopVersionMismatchBanner {...props} api={props.api} />;
}

function DesktopVersionMismatchBanner({
  api,
  bridge,
  locale,
  onOpenUpdates,
  clientVersionOverride,
}: Omit<VersionMismatchBannerProps, "api"> & { api: WorkspaceApi }) {
  const t = (key: AppMessageKey, vars?: Record<string, string | number>) =>
    vars ? translateVars(locale, key, vars) : translate(locale, key);

  const [clientVersion, setClientVersion] = useState<string | null>(
    clientVersionOverride ?? null,
  );
  const [sysVersion, setSysVersion] = useState<SystemVersionView | null>(null);
  const [serverUpdate, setServerUpdate] = useState<ServerUpdateView | null>(null);
  const [acting, setActing] = useState(false);
  const [feedback, setFeedback] = useState<{ kind: "info" | "error"; text: string } | null>(
    null,
  );
  const [copied, setCopied] = useState(false);
  const actingRef = useRef(false);

  const refresh = useCallback(async () => {
    const [ver, upd] = await Promise.all([
      api.getSystemVersion?.().catch(() => null) ?? Promise.resolve(null),
      api.getSystemUpdate?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    if (ver) setSysVersion(ver);
    if (upd) setServerUpdate(upd);
  }, [api]);

  useEffect(() => {
    let active = true;
    if (!clientVersionOverride) {
      void getTauriAppVersion()
        .catch(() => bridge.desktopUpdateStatus?.().then((s) => s.currentVersion) ?? null)
        .then((v) => {
          if (active && v) setClientVersion(v);
        })
        .catch(() => undefined);
    }
    void refresh();
    return () => {
      active = false;
    };
  }, [bridge, clientVersionOverride, refresh]);

  const compatibility: BotSeatCompatibilityState | null =
    clientVersion && sysVersion
      ? botSeatCompatibility(
          clientVersion,
          sysVersion.releaseVersion,
          sysVersion.apiProtocolVersion,
          {
            minimumClientVersion: sysVersion.minimumClientVersion,
            maximumClientVersionExclusive: sysVersion.maximumClientVersionExclusive,
            recommendedClientVersion: sysVersion.recommendedClientVersion,
          },
        )
      : null;

  if (
    !compatibility ||
    compatibility === "compatible" ||
    compatibility === "update-recommended" ||
    compatibility === "unknown"
  ) {
    return null;
  }

  const isServerUpdating =
    serverUpdate?.request?.status === "queued" ||
    serverUpdate?.request?.status === "pending" ||
    serverUpdate?.request?.status === "running" ||
    serverUpdate?.request?.status === "updating";
  const canUpdateServer = Boolean(serverUpdate?.agentAvailable && api.triggerSystemUpdate);

  const handlePrimaryAction = async () => {
    if (actingRef.current) return;
    if (isServerUpdating) {
      onOpenUpdates();
      return;
    }
    actingRef.current = true;
    setActing(true);
    setFeedback(null);
    try {
      setFeedback({ kind: "info", text: t("versionMismatchStarting") });
      if (compatibility === "client-update-required") {
        if (!bridge.desktopUpdateStatus || !bridge.desktopUpdateDownload) {
          throw new Error(t("versionMismatchDesktopUpdaterUnavailable"));
        }
        // The compatible release follows the server's update channel.
        const preferredTrack = sysVersion?.updateChannel === "beta" ? "beta" : "stable";
        let update: DesktopUpdateSnapshot | null = snapshotFromStatus(
          await bridge.desktopUpdateStatus(),
        );
        if (update.status === "downloaded") {
          requestDesktopUpdateRestart(update);
          setFeedback({ kind: "info", text: t("versionMismatchUpdateStarted") });
          return;
        }
        if (update.status !== "available" || update.track !== preferredTrack) {
          update = await checkDesktopUpdate(bridge, preferredTrack);
        }
        if (update?.status !== "available") {
          throw new Error(
            localizeDesktopUpdateMessage(update?.message, locale) || t("versionMismatchNoRelease"),
          );
        }
        // The restart dialog opens by itself once the download finishes.
        await bridge.desktopUpdateDownload(preferredTrack);
        setFeedback({ kind: "info", text: t("versionMismatchUpdateStarted") });
      } else if (canUpdateServer) {
        const next = await api.triggerSystemUpdate!(clientVersion ?? undefined);
        setServerUpdate(next);
        setFeedback({ kind: "info", text: t("versionMismatchUpdateStarted") });
      } else {
        const prereleaseFlag = clientVersion?.includes("-") ? " --allow-prerelease" : "";
        const cmd = `botseat update --version ${clientVersion}${prereleaseFlag}`;
        await navigator.clipboard?.writeText(cmd);
        setCopied(true);
        setFeedback({ kind: "info", text: t("versionMismatchCommandCopied") });
        setTimeout(() => setCopied(false), 3000);
      }
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      setFeedback({
        kind: "error",
        text: `${t("versionMismatchStartFailed")}${locale.startsWith("zh") ? "：" : ": "}${
          detail || t("versionMismatchRetryFromSettings")
        }`,
      });
    } finally {
      actingRef.current = false;
      setActing(false);
    }
  };

  const title = isServerUpdating
    ? t("versionMismatchServerUpdatingTitle")
    : compatibility === "client-update-required"
      ? t("versionMismatchClientRequiredTitle")
      : t("versionMismatchServerRequiredTitle");

  const guidance = isServerUpdating
    ? t("versionMismatchServerUpdatingDesc", {
        message: serverUpdate?.request?.message || t("versionMismatchUpdatingFallback"),
      })
    : compatibility === "client-update-required"
      ? t("versionMismatchClientRequiredDesc")
      : t("versionMismatchServerRequiredDesc");

  const versionsLine = t("versionMismatchVersionsLine", {
    client: clientVersion ?? "—",
    server: sysVersion?.releaseVersion || t("versionMismatchNotReported"),
  });

  const actionLabel = isServerUpdating
    ? t("versionMismatchViewProgress")
    : compatibility === "client-update-required"
      ? t("versionMismatchUpdateDesktop")
      : canUpdateServer
        ? t("versionMismatchUpdateServer")
        : copied
          ? t("versionMismatchCopied")
          : t("versionMismatchCopyCommand");

  const ActionIcon = isServerUpdating
    ? RefreshCw
    : compatibility === "client-update-required" || canUpdateServer
      ? Download
      : copied
        ? Check
        : Copy;

  return (
    <aside
      role="alert"
      data-testid="version-mismatch-banner"
      data-compatibility={compatibility}
      className="fixed bottom-4 right-4 z-50 w-[380px] max-w-[calc(100vw-2rem)] rounded-[var(--radius-lg)] border border-[var(--warning)]/40 bg-[var(--bg-elevated)] p-3.5 shadow-lg backdrop-blur-md"
    >
      <div className="flex items-start gap-2.5">
        <AlertTriangle
          className="mt-0.5 size-4 shrink-0 text-[var(--warning)]"
          strokeWidth={1.9}
          aria-hidden="true"
        />
        <div className="min-w-0 flex-1 space-y-1.5">
          <div className="text-[13px] font-semibold text-[var(--text-primary)]">{title}</div>
          <p className="text-[12px] leading-[1.45] text-[var(--text-secondary)]">
            {guidance}
          </p>
          <div className="text-[11px] font-mono text-[var(--text-tertiary)]">
            {versionsLine}
          </div>
          {feedback ? (
            <p
              className={`text-[11px] ${
                feedback.kind === "error"
                  ? "text-[var(--danger)]"
                  : "text-[var(--text-secondary)]"
              }`}
            >
              {feedback.text}
            </p>
          ) : null}
          <div className="flex items-center gap-2 pt-1">
            <Button
              variant="primary"
              size="xs"
              loading={acting}
              leftIcon={<ActionIcon className="size-3.5" strokeWidth={1.75} />}
              onClick={() => void handlePrimaryAction()}
            >
              {actionLabel}
            </Button>
            <Button variant="ghost" size="xs" onClick={onOpenUpdates}>
              {t("versionMismatchDetails")}
            </Button>
          </div>
        </div>
      </div>
    </aside>
  );
}
