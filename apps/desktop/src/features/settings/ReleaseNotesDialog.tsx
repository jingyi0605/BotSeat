import { useEffect, useState } from "react";
import { ExternalLink, LoaderCircle } from "lucide-react";
import { MarkdownText, Modal } from "../../components/ui";
import { translator } from "../updates/desktopUpdate";
import { hostBridge, type DesktopReleaseNotesView, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import { selectLocalizedReleaseNotes } from "./release-notes";
import { settingsPrimaryButton, settingsSecondaryButton } from "./settingsButtons";

type NotesState =
  | { status: "loading" }
  | { status: "ready"; notes: DesktopReleaseNotesView }
  | { status: "error" };

const RELEASES_PAGE = "https://github.com/jingyi0605/BotSeat/releases";

export function ReleaseNotesDialog({
  version,
  open,
  onOpenChange,
  locale,
  bridge = hostBridge,
}: {
  version: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  locale: Locale;
  bridge?: HostBridge;
}) {
  const t = translator(locale);
  const [state, setState] = useState<NotesState>({ status: "loading" });
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setState({ status: "loading" });
    const load = bridge.desktopUpdateReleaseNotes?.(version);
    if (!load) {
      setState({ status: "error" });
      return;
    }
    load.then(
      (notes) => {
        if (cancelled) return;
        setState({
          status: "ready",
          notes: notes ?? { version, notes: null, url: RELEASES_PAGE },
        });
      },
      () => {
        if (!cancelled) setState({ status: "error" });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [bridge, open, version, attempt]);

  const markdown =
    state.status === "ready" && state.notes.notes
      ? selectLocalizedReleaseNotes(state.notes.notes, locale)
      : "";

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="lg"
      title={t("releaseNotesTitle")}
      description={t("releaseNotesVersion", { version })}
      closeLabel={t("releaseNotesClose")}
      footer={
        <div className="flex w-full justify-end gap-2">
          <button
            className={settingsSecondaryButton}
            disabled={state.status !== "ready"}
            onClick={() => {
              if (state.status !== "ready") return;
              const url = state.notes.url;
              if (bridge.openExternalUrl) void bridge.openExternalUrl(url).catch(() => undefined);
              else window.open(url, "_blank", "noopener");
            }}
            type="button"
          >
            <ExternalLink aria-hidden className="size-3.5" />
            {t("releaseNotesViewOnGithub")}
          </button>
          <button className={settingsPrimaryButton} onClick={() => onOpenChange(false)} type="button">
            {t("releaseNotesClose")}
          </button>
        </div>
      }
    >
      <div className="max-h-[min(520px,calc(100vh-14rem))] overflow-y-auto" data-release-notes-body>
        {state.status === "loading" ? (
          <div
            aria-live="polite"
            className="flex items-center gap-2 py-6 text-[13px] text-[var(--text-secondary)]"
            role="status"
          >
            <LoaderCircle aria-hidden className="size-3.5 animate-spin" />
            {t("releaseNotesLoading")}
          </div>
        ) : state.status === "error" ? (
          <div className="flex flex-col items-start gap-3 py-2" role="alert">
            <p className="text-[13px] text-[var(--status-danger-fg)]">{t("releaseNotesLoadFailed")}</p>
            <button
              className={settingsSecondaryButton}
              onClick={() => setAttempt((count) => count + 1)}
              type="button"
            >
              {t("releaseNotesRetry")}
            </button>
          </div>
        ) : markdown ? (
          <MarkdownText content={markdown} />
        ) : (
          <p className="py-6 text-[13px] text-[var(--text-secondary)]">{t("releaseNotesEmpty")}</p>
        )}
      </div>
    </Modal>
  );
}

/** The "View release notes" button together with the dialog it opens. */
export function ReleaseNotesButton({
  version,
  locale,
  bridge,
}: {
  version: string;
  locale: Locale;
  bridge?: HostBridge;
}) {
  const t = translator(locale);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button className={settingsSecondaryButton} onClick={() => setOpen(true)} type="button">
        {t("releaseNotesView")}
      </button>
      {open ? (
        <ReleaseNotesDialog bridge={bridge} locale={locale} onOpenChange={setOpen} open version={version} />
      ) : null}
    </>
  );
}
