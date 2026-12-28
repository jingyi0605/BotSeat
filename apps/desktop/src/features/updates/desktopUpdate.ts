import { useCallback, useEffect, useRef, useState } from "react";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type {
  DesktopUpdateSnapshot,
  DesktopUpdateStatusView,
  HostBridge,
} from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

/** Window event that asks the restart dialog to open for a downloaded update. */
export const DESKTOP_UPDATE_RESTART_EVENT = "botseat:request-update-restart";

const ACTIVE_UPDATE_STATUSES: ReadonlySet<DesktopUpdateSnapshot["status"]> = new Set([
  "available",
  "downloading",
  "downloaded",
  "installing",
]);

export type Translator = (key: AppMessageKey, vars?: Record<string, string | number>) => string;

export function translator(locale: Locale): Translator {
  return (key, vars) => (vars ? translateVars(locale, key, vars) : translate(locale, key));
}

/** Whether the snapshot represents an update the user can act on (badge + account card). */
export function hasDesktopUpdate(snapshot: DesktopUpdateSnapshot | null | undefined): boolean {
  return Boolean(snapshot && ACTIVE_UPDATE_STATUSES.has(snapshot.status));
}

export function desktopUpdateProgress(snapshot: DesktopUpdateSnapshot): number | null {
  return snapshot.progress !== null && Number.isFinite(snapshot.progress)
    ? Math.round(Math.max(0, Math.min(100, snapshot.progress)))
    : null;
}

export function requestDesktopUpdateRestart(snapshot: DesktopUpdateSnapshot) {
  window.dispatchEvent(new CustomEvent(DESKTOP_UPDATE_RESTART_EVENT, { detail: snapshot }));
}

/** Builds a snapshot from an older host status response that predates `snapshot`. */
export function snapshotFromStatus(status: DesktopUpdateStatusView): DesktopUpdateSnapshot {
  if (status.snapshot) return status.snapshot;
  const downloaded = status.downloadedVersion ?? null;
  const last = status.lastCheck ?? null;
  return {
    currentVersion: status.currentVersion,
    latestVersion: downloaded ?? last?.version ?? null,
    status: downloaded
      ? "downloaded"
      : last?.available
        ? "available"
        : last
          ? "up-to-date"
          : "idle",
    progress: downloaded ? 100 : null,
    message: null,
    failureKind: null,
    track: status.track,
  };
}

/**
 * Subscribes to the host's desktop update snapshot. Every view (badge, account card,
 * restart dialog, Settings) reads the same host-owned state through this hook.
 */
export function useDesktopUpdateSnapshot(bridge: HostBridge, enabled: boolean) {
  const [snapshot, setSnapshot] = useState<DesktopUpdateSnapshot | null>(null);

  useEffect(() => {
    if (!enabled) {
      setSnapshot(null);
      return;
    }
    let active = true;
    let received = false;
    const unsubscribe = bridge.subscribeDesktopUpdateChanged?.((next) => {
      received = true;
      if (active) setSnapshot(next);
    });
    void bridge
      .desktopUpdateStatus?.()
      .then((status) => {
        if (active && !received) setSnapshot(snapshotFromStatus(status));
      })
      .catch(() => undefined);
    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [bridge, enabled]);

  const refresh = useCallback(async () => {
    const status = await bridge.desktopUpdateStatus?.();
    if (!status) return null;
    const next = snapshotFromStatus(status);
    setSnapshot(next);
    return next;
  }, [bridge]);

  return { snapshot, setSnapshot, refresh };
}

/**
 * Runs a check and returns the published snapshot. The host emits the result too,
 * so subscribers update on their own; this is for callers that need the answer.
 */
export async function checkDesktopUpdate(
  bridge: HostBridge,
  trackOverride?: "stable" | "beta",
): Promise<DesktopUpdateSnapshot | null> {
  if (!bridge.desktopUpdateCheck) return null;
  const result = await bridge.desktopUpdateCheck(trackOverride);
  const status = await bridge.desktopUpdateStatus?.().catch(() => null);
  if (status?.snapshot && (!trackOverride || status.snapshot.track === trackOverride)) {
    return status.snapshot;
  }
  // Older hosts, or a check on another channel than the published snapshot: use the result.
  return {
    currentVersion: result.currentVersion,
    latestVersion: result.version ?? null,
    status: result.failureKind ? "error" : result.available ? "available" : "up-to-date",
    progress: null,
    message: result.failureKind ? (result.errorMessage ?? null) : null,
    failureKind: (result.failureKind as DesktopUpdateSnapshot["failureKind"]) ?? null,
    track: result.track,
  };
}

/** Sidebar account menu behaviour, matching OutcomeGo's account menu update flow. */
export function useAccountMenuUpdate(bridge: HostBridge, enabled: boolean, locale: Locale) {
  const t = translator(locale);
  const { snapshot, setSnapshot } = useDesktopUpdateSnapshot(bridge, enabled);
  const [menuOpen, setMenuOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [startingDownload, setStartingDownload] = useState(false);
  const startingDownloadRef = useRef(false);
  const openingUpdateDialog = useRef(false);
  const lastStatus = useRef<DesktopUpdateSnapshot["status"] | null>(null);

  // A finished download closes the menu so the restart dialog can take focus.
  useEffect(() => {
    const status = snapshot?.status ?? null;
    if (status === "downloaded" && lastStatus.current !== "downloaded") {
      openingUpdateDialog.current = true;
      setMenuOpen(false);
    }
    lastStatus.current = status;
  }, [snapshot?.status]);

  const onOpenChange = (open: boolean) => {
    setMenuOpen(open);
    if (!open || !enabled) return;
    openingUpdateDialog.current = false;
    setError(null);
    void (async () => {
      const status = await bridge.desktopUpdateStatus?.();
      if (!status) return;
      const current = snapshotFromStatus(status);
      setSnapshot(current);
      // Idle, or a failed attempt: look again so a retry is offered right away.
      if (current.status === "idle" || current.status === "error") {
        const checked = await checkDesktopUpdate(bridge);
        if (checked) setSnapshot(checked);
      }
    })().catch(() => setError(t("clientUpdateMenuCheckFailed")));
  };

  const download = async () => {
    if (!snapshot || startingDownloadRef.current) return;
    setError(null);
    if (snapshot.status === "downloaded") {
      openingUpdateDialog.current = true;
      setMenuOpen(false);
      requestDesktopUpdateRestart(snapshot);
      return;
    }
    if (snapshot.status !== "available" || !bridge.desktopUpdateDownload) return;
    startingDownloadRef.current = true;
    setStartingDownload(true);
    try {
      await bridge.desktopUpdateDownload();
    } catch {
      setError(t("clientUpdateMenuDownloadFailed"));
    } finally {
      startingDownloadRef.current = false;
      setStartingDownload(false);
    }
  };

  /** Keeps focus from returning to the trigger when the restart dialog is opening. */
  const onCloseAutoFocus = (event: Event) => {
    if (!openingUpdateDialog.current) return;
    event.preventDefault();
    openingUpdateDialog.current = false;
  };

  const progress = snapshot ? desktopUpdateProgress(snapshot) : null;
  const description = !hasDesktopUpdate(snapshot)
    ? ""
    : snapshot?.status === "downloaded"
      ? t("clientUpdateA11yReady")
      : snapshot?.status === "downloading"
        ? t("clientUpdateA11yDownloading", { progress: progress === null ? "" : `, ${progress}%` })
        : snapshot?.status === "installing"
          ? t("clientUpdateA11yInstalling")
          : t("clientUpdateA11yAvailable");

  return {
    snapshot,
    hasUpdate: hasDesktopUpdate(snapshot),
    description,
    menuOpen,
    onOpenChange,
    onCloseAutoFocus,
    error,
    startingDownload,
    download,
  };
}

type MessageRule = { pattern: RegExp; render: (match: RegExpExecArray, t: Translator) => string };

const VERSION = String.raw`v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)`;

// The host reports its update states in English; translate the known copy and keep the rest.
const DESKTOP_MESSAGES: readonly MessageRule[] = [
  { pattern: /^You’re up to date$/, render: (_, t) => t("desktopUpdateMsgUpToDate") },
  {
    pattern: /^No published desktop release is available yet\.$/,
    render: (_, t) => t("desktopUpdateMsgNoRelease"),
  },
  {
    pattern: /^Restart BotSeat to finish installing the update$/,
    render: (_, t) => t("desktopUpdateMsgRestartToInstall"),
  },
  {
    pattern: /^Downloading (\d{1,3})%$/,
    render: (m, t) => t("desktopUpdateMsgDownloading", { percent: m[1] ?? "" }),
  },
  {
    pattern: /^Restarting to install the update$/,
    render: (_, t) => t("desktopUpdateMsgRestarting"),
  },
  {
    pattern: /^The update service returned HTTP (\d{3})\. Try again in a few minutes\.$/,
    render: (m, t) => t("desktopUpdateMsgHttp", { status: m[1] ?? "" }),
  },
  {
    pattern: /^The update service returned an HTTP error\. Try again in a few minutes\.$/,
    render: (_, t) => t("desktopUpdateMsgHttpGeneric"),
  },
  {
    pattern: /^The update service is currently unreachable\. Check your connection and try again\.$/,
    render: (_, t) => t("desktopUpdateMsgUnreachable"),
  },
  {
    pattern: /^The update service returned invalid release information\. Try again later\.$/,
    render: (_, t) => t("desktopUpdateMsgInvalidInfo"),
  },
  {
    pattern: /^The downloaded update failed signature verification and was not installed\.$/,
    render: (_, t) => t("updatesFailSignature"),
  },
  {
    pattern: /^The downloaded update cannot be installed on this platform\.$/,
    render: (_, t) => t("updatesFailUnsupported"),
  },
  {
    pattern: /^The update could not be downloaded\. Try again\.$/,
    render: (_, t) => t("desktopUpdateMsgDownloadRetry"),
  },
  {
    pattern: /^The desktop update failed\. Try again\.$/,
    render: (_, t) => t("desktopUpdateMsgFailedRetry"),
  },
  {
    pattern: /^Update service returned (\d{3})$/,
    render: (m, t) => t("desktopUpdateMsgServiceStatus", { status: m[1] ?? "" }),
  },
  {
    pattern: /^Update service returned a malformed release manifest$/,
    render: (_, t) => t("desktopUpdateMsgMalformedManifest"),
  },
  {
    pattern: new RegExp(
      String.raw`^Desktop ${VERSION} is available\. This copy can’t update itself, so download the new version to replace it\.$`,
    ),
    render: (m, t) => t("updatesDesktopAvailable", { version: m[1] ?? "" }),
  },
];

/** Translates the desktop updater's known status text; other text stays as reported. */
export function localizeDesktopUpdateMessage(
  message: string | null | undefined,
  locale: Locale,
): string | null {
  const text = message?.trim();
  if (!text) return null;
  const t = translator(locale);
  for (const rule of DESKTOP_MESSAGES) {
    const match = rule.pattern.exec(text);
    if (match) return rule.render(match, t);
  }
  return text;
}

const FAILURE_SUMMARY: Record<string, AppMessageKey> = {
  "signature-invalid": "updatesFailSignature",
  "feed-malformed": "updatesFailManifest",
  "feed-http-status": "updatesFailRefused",
  "service-unavailable": "updatesFailUnreachable",
  "download-failed": "updatesFailDownload",
  "apply-unsupported": "updatesFailUnsupported",
};

/** Settings description for a failed update: the category summary plus the host's detail. */
export function clientUpdateFailure(snapshot: DesktopUpdateSnapshot, locale: Locale): string {
  const t = translator(locale);
  const summary = t(FAILURE_SUMMARY[snapshot.failureKind ?? ""] ?? "updatesFailGeneric");
  const detail = localizeDesktopUpdateMessage(snapshot.message, locale);
  return detail && detail !== summary
    ? t("updatesFailWithDetail", { summary, message: detail })
    : summary;
}
