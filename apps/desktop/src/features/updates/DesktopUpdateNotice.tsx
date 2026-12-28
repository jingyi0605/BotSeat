import { useEffect, useRef, useState } from "react";
import { ArrowDownToLine, ArrowUp, ArrowUpRight, Check, LoaderCircle, RotateCw } from "lucide-react";
import { Button, Modal } from "../../components/ui";
import type { DesktopUpdateSnapshot, HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import {
  DESKTOP_UPDATE_RESTART_EVENT,
  desktopUpdateProgress,
  hasDesktopUpdate,
  snapshotFromStatus,
  translator,
} from "./desktopUpdate";

/** Pill inside the lower-left account capsule; a dot when the sidebar footer is compact. */
export function DesktopUpdateBadge({
  snapshot,
  locale,
  descriptionId,
  description,
}: {
  snapshot: DesktopUpdateSnapshot | null;
  locale: Locale;
  descriptionId: string;
  description: string;
}) {
  if (!snapshot || !hasDesktopUpdate(snapshot)) return null;
  const t = translator(locale);
  const progress = desktopUpdateProgress(snapshot);
  const label =
    snapshot.status === "downloaded"
      ? t("clientUpdateBadgeRestart")
      : snapshot.status === "downloading"
        ? progress === null
          ? t("clientUpdateBadgeUpdating")
          : `${progress}%`
        : snapshot.status === "installing"
          ? t("clientUpdateBadgeRestarting")
          : t("clientUpdateBadgeUpdate");
  const Icon = snapshot.status === "downloaded" ? RotateCw : ArrowUp;
  return (
    <>
      <span
        aria-hidden="true"
        className="bs-sidebar-update-badge"
        data-desktop-update-badge={snapshot.status}
        data-testid="sidebar-update-tag"
      >
        <Icon className="size-2.5 shrink-0" strokeWidth={2.5} />
        <span className="bs-sidebar-update-badge-label">{label}</span>
      </span>
      <span className="sr-only" id={descriptionId} role="status">
        {description}
      </span>
    </>
  );
}

/** Update card at the top of the account menu, as in OutcomeGo's account menu. */
export function DesktopUpdateCard({
  snapshot,
  locale,
  startingDownload,
  onUpdate,
}: {
  snapshot: DesktopUpdateSnapshot;
  locale: Locale;
  startingDownload: boolean;
  onUpdate: () => void;
}) {
  const t = translator(locale);
  const downloading = snapshot.status === "downloading" || startingDownload;
  const ready = snapshot.status === "downloaded";
  const installing = snapshot.status === "installing";
  const progress = desktopUpdateProgress(snapshot);
  const Icon = ready ? Check : installing ? RotateCw : ArrowDownToLine;

  return (
    <div className="bs-update-card" data-desktop-update-card="" data-testid="sidebar-update-card">
      <div className="flex items-center gap-2.5">
        <span className="bs-update-card-icon">
          <Icon aria-hidden="true" className="size-4" strokeWidth={1.8} />
        </span>
        <div className="min-w-0 flex-1">
          <p aria-live="polite" className="text-[12.5px] font-medium leading-[18px] text-[var(--text-primary)]">
            {downloading
              ? t("clientUpdateCardDownloading")
              : ready
                ? t("clientUpdateCardReady")
                : installing
                  ? t("clientUpdateCardInstalling")
                  : t("clientUpdateCardAvailable")}
          </p>
          <p className="mt-0.5 truncate text-[11px] leading-4 text-[var(--text-secondary)]">
            {ready
              ? t("clientUpdateCardReadyHint")
              : installing
                ? t("clientUpdateCardInstallingHint")
                : snapshot.latestVersion
                  ? t("clientUpdateCardVersion", { version: snapshot.latestVersion })
                  : t("clientUpdateCardVersionUnknown")}
          </p>
        </div>
      </div>

      {downloading || installing ? (
        <div className="mt-3">
          <div className="mb-1.5 flex items-center justify-between gap-2 text-[11px] leading-4 text-[var(--text-secondary)]">
            <span>{installing ? t("clientUpdateCardSeeYou") : t("clientUpdateCardKeepWorking")}</span>
            <span className="bs-update-card-accent tabular-nums">
              {installing ? (
                <LoaderCircle aria-hidden="true" className="size-3 animate-spin motion-reduce:animate-none" />
              ) : progress === null ? (
                t("clientUpdateCardPreparing")
              ) : (
                `${progress}%`
              )}
            </span>
          </div>
          <div
            aria-label={installing ? t("clientUpdateCardInstallingAria") : t("clientUpdateCardDownloading")}
            aria-valuemax={100}
            aria-valuemin={0}
            aria-valuenow={installing ? undefined : (progress ?? undefined)}
            className="bs-update-card-track"
            role="progressbar"
          >
            <div
              className={`bs-update-card-fill${installing || progress === null ? " animate-pulse motion-reduce:animate-none" : ""}`}
              style={{ width: installing ? "100%" : progress === null ? "35%" : `${progress}%` }}
            />
          </div>
        </div>
      ) : (
        <button className="bs-update-card-button" onClick={onUpdate} type="button">
          {ready ? <RotateCw aria-hidden="true" className="size-3.5" /> : null}
          {ready ? t("clientUpdateRestartToUpdate") : t("clientUpdateCardDownload")}
          {!ready ? <ArrowUpRight aria-hidden="true" className="size-3.5" /> : null}
        </button>
      )}
    </div>
  );
}

/** "Update ready" prompt; opens once per downloaded version or when asked to restart. */
export function DesktopUpdateDialog({
  bridge,
  locale,
  enabled,
}: {
  bridge: HostBridge;
  locale: Locale;
  enabled: boolean;
}) {
  const t = translator(locale);
  const [snapshot, setSnapshot] = useState<DesktopUpdateSnapshot | null>(null);
  const [open, setOpen] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const notifiedVersion = useRef<string | null>(null);
  const installingRef = useRef(false);

  useEffect(() => {
    if (!enabled) return;
    let active = true;
    let received = false;
    const receive = (next: DesktopUpdateSnapshot) => {
      if (!active) return;
      setSnapshot(next);
      const version = next.latestVersion ?? "downloaded";
      if (next.status === "downloaded" && notifiedVersion.current !== version) {
        notifiedVersion.current = version;
        setError(null);
        setOpen(true);
      }
    };
    const request = (event: Event) => {
      const next = (event as CustomEvent<DesktopUpdateSnapshot>).detail;
      if (next.status !== "downloaded") return;
      received = true;
      receive(next);
      setError(null);
      setOpen(true);
    };
    window.addEventListener(DESKTOP_UPDATE_RESTART_EVENT, request);
    const unsubscribe = bridge.subscribeDesktopUpdateChanged?.((next) => {
      received = true;
      receive(next);
    });
    void bridge
      .desktopUpdateStatus?.()
      .then((status) => {
        if (!received) receive(snapshotFromStatus(status));
      })
      .catch(() => undefined);
    return () => {
      active = false;
      unsubscribe?.();
      window.removeEventListener(DESKTOP_UPDATE_RESTART_EVENT, request);
    };
  }, [bridge, enabled]);

  const install = async () => {
    if (!bridge.desktopUpdateInstall || snapshot?.status !== "downloaded" || installingRef.current) {
      return;
    }
    installingRef.current = true;
    setInstalling(true);
    setError(null);
    try {
      await bridge.desktopUpdateInstall();
      // The installer was handed off without quitting (macOS / Linux packages).
      setOpen(false);
    } catch {
      setError(t("clientUpdateDialogRestartFailed"));
      const status = await bridge.desktopUpdateStatus?.().catch(() => null);
      if (status) setSnapshot(snapshotFromStatus(status));
    } finally {
      installingRef.current = false;
      setInstalling(false);
    }
  };

  if (!enabled) return null;
  return (
    <Modal
      open={open}
      onOpenChange={(next) => !installingRef.current && setOpen(next)}
      size="sm"
      hideClose
      title={t("clientUpdateDialogTitle")}
      description={
        snapshot?.latestVersion
          ? t("clientUpdateDialogBody", { version: snapshot.latestVersion })
          : t("clientUpdateDialogBodyNoVersion")
      }
      footer={
        <div className="grid w-full grid-cols-[minmax(0,132px)_minmax(0,1fr)] gap-2 max-[360px]:grid-cols-1">
          <Button variant="secondary" disabled={installing} onClick={() => setOpen(false)}>
            {t("clientUpdateDialogNotNow")}
          </Button>
          <Button
            variant="primary"
            data-testid="desktop-update-restart"
            disabled={installing || snapshot?.status !== "downloaded"}
            loading={installing}
            leftIcon={installing ? undefined : <RotateCw strokeWidth={1.8} />}
            onClick={() => void install()}
          >
            {installing ? t("clientUpdateRestarting") : t("clientUpdateRestartToUpdate")}
          </Button>
        </div>
      }
    >
      {error ? (
        <p className="text-[13px] text-[var(--status-danger-fg)]" role="alert">
          {error}
        </p>
      ) : null}
    </Modal>
  );
}
