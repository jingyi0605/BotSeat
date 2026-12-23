import { useEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import { IconButton, SegmentedControl } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, PreviewDocumentTarget } from "../../lib/types";
import { VncTakeoverView } from "../screen-voice/VncTakeoverView";
import { InspectorActivity } from "./InspectorActivity";
import { LibraryView } from "./LibraryView";

type InspectorTab = "activity" | "library";

export interface BotInspectorProps {
  api: WorkspaceApi | null;
  bot: BotSummary;
  /** All bots, used as forward targets for archived library files. */
  bots: BotSummary[];
  locale: Locale;
  enterprisePaused: boolean;
  /** Run to expand first (e.g. the one whose status was clicked in chat). */
  focusRunId?: string | null;
  /** Changes whenever the user asks to focus again; switches back to the activity tab. */
  focusSeq?: number;
  libraryRefreshSeq?: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  onClose: () => void;
}

/**
 * Right-hand bot panel: a centered bot header, the bot's dedicated computer preview, then
 * Activity (scheduled tasks + folded run log) / Library tabs scoped to that bot.
 */
export function BotInspector({
  api,
  bot,
  bots,
  locale,
  enterprisePaused,
  focusRunId,
  focusSeq = 0,
  libraryRefreshSeq,
  onPreviewDocument,
  onClose,
}: BotInspectorProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [tab, setTab] = useState<InspectorTab>("activity");
  const [runLogOpen, setRunLogOpen] = useState(false);
  const revealedSeqRef = useRef(0);

  useEffect(() => {
    setRunLogOpen(false);
  }, [bot.id]);

  useEffect(() => {
    if (focusSeq > 0) {
      setTab("activity");
      setRunLogOpen(true);
    }
  }, [focusSeq]);

  return (
    <>
      <header className="bs-inspector-head">
        <IconButton
          label={t("close")}
          size="sm"
          className="bs-inspector-head-close"
          onClick={onClose}
        >
          <X strokeWidth={1.75} />
        </IconButton>
        <span className="bs-inspector-avatar">
          <BotAvatar
            icon={bot.icon}
            color={bot.color}
            avatarUrl={bot.avatarUrl}
            fallbackName={bot.name}
            size={60}
          />
        </span>
        <h2 className="max-w-full truncate text-h3 text-[var(--text-primary)]">{bot.name}</h2>
        {bot.title ? (
          <p className="mt-0.5 max-w-full truncate text-caption text-[var(--text-tertiary)]">
            {bot.title}
          </p>
        ) : null}
      </header>

      <div
        className="bs-inspector-scroll"
        data-testid="bot-inspector-body"
        onScroll={(event) => {
          const el = event.currentTarget;
          el.dataset.scrolled = el.scrollTop > 0 ? "true" : "false";
        }}
      >
        <div className="flex min-h-full flex-col gap-4 px-4">
          <section>
            <VncTakeoverView
              api={api}
              botId={bot.id}
              botName={bot.name}
              locale={locale}
              enterprisePaused={enterprisePaused}
              compact
            />
          </section>

          <section className="flex flex-1 flex-col">
            <SegmentedControl<InspectorTab>
              ariaLabel={bot.name}
              size="sm"
              fullWidth
              value={tab}
              onChange={setTab}
              options={[
                { value: "activity", label: t("inspectorActivityTab") },
                { value: "library", label: t("inspectorLibraryTab") },
              ]}
            />
            {tab === "activity" ? (
              <InspectorActivity
                api={api}
                bot={bot}
                locale={locale}
                focusRunId={focusRunId ?? null}
                focusSeq={focusSeq}
                logOpen={runLogOpen}
                onLogOpenChange={setRunLogOpen}
                revealedSeqRef={revealedSeqRef}
              />
            ) : (
              <div className="pt-4 pb-5">
                <LibraryView
                  api={api}
                  bots={bots}
                  locale={locale}
                  enterprisePaused={enterprisePaused}
                  refreshSeq={libraryRefreshSeq}
                  onPreviewDocument={onPreviewDocument}
                  botId={bot.id}
                  compact
                />
              </div>
            )}
          </section>
        </div>
      </div>
    </>
  );
}
