import { useEffect, useRef, useState } from "react";
import { UserRound, X } from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import { IconButton, SegmentedControl, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, InspectorTarget, PreviewDocumentTarget } from "../../lib/types";
import { VncTakeoverView } from "../screen-voice/VncTakeoverView";
import { InspectorActivity } from "./InspectorActivity";
import { LibraryView } from "./LibraryView";

type InspectorTab = "activity" | "library";

export interface BotInspectorProps {
  api: WorkspaceApi | null;
  target: InspectorTarget;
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

function GroupMembers({
  api,
  bots,
  locale,
  channelId,
  updatedAt,
}: Pick<BotInspectorProps, "api" | "bots" | "locale"> & {
  channelId: string;
  updatedAt: string;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [ids, setIds] = useState<string[] | null>();
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!api?.getGroupMemberBotIds) {
      setIds(null);
      return;
    }
    const controller = new AbortController();
    void api
      .getGroupMemberBotIds(channelId, controller.signal)
      .then((members) => {
        if (!controller.signal.aborted) setIds(members);
      })
      .catch(() => {
        if (!controller.signal.aborted) setIds(null);
      });
    return () => controller.abort();
  }, [api, channelId, updatedAt, attempt]);

  if (ids === undefined) return <div className="flex justify-center py-5"><Spinner size={16} /></div>;
  if (ids === null) {
    return (
      <div role="alert" className="text-center text-caption text-[var(--text-secondary)]">
        {t("inspectorMembersFailed")}{" "}
        <button
          type="button"
          className="underline"
          onClick={() => {
            setIds(undefined);
            setAttempt((n) => n + 1);
          }}
        >
          {t("retry")}
        </button>
      </div>
    );
  }

  const byId = new Map(bots.map((bot) => [bot.id, bot]));
  return (
    <ul aria-label={t("inspectorMembers")} className="grid grid-cols-5 gap-x-1 gap-y-3 text-center text-caption text-[var(--text-secondary)]">
      <li className="flex min-w-0 flex-col items-center gap-1">
        <span className="grid size-10 place-items-center rounded-full bg-[var(--bg-surface-subtle)]">
          <UserRound size={21} strokeWidth={1.75} />
        </span>
        {t("inspectorYou")}
      </li>
      {ids.map((id) => {
        const bot = byId.get(id);
        const name = bot?.name || t("groupBotFallback");
        return (
          <li key={id} className="flex min-w-0 flex-col items-center gap-1" title={name}>
            <BotAvatar size={40} icon={bot?.icon} color={bot?.color} avatarUrl={bot?.avatarUrl} fallbackName={name} />
            <span className="w-full truncate">{name}</span>
          </li>
        );
      })}
    </ul>
  );
}

export function BotInspector({
  api,
  target,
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
  const bot = target.kind === "group" ? null : target;
  const [tab, setTab] = useState<InspectorTab>("activity");
  const [runLogOpen, setRunLogOpen] = useState(false);
  const revealedSeqRef = useRef(0);

  useEffect(() => {
    setRunLogOpen(false);
  }, [target.id]);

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
        {bot && (
          <span className="bs-inspector-avatar">
            <BotAvatar
              icon={bot.icon}
              color={bot.color}
              avatarUrl={bot.avatarUrl}
              fallbackName={bot.name}
              size={60}
            />
          </span>
        )}
        <h2 className={`max-w-full truncate text-h3 text-[var(--text-primary)] ${bot ? "" : "px-8"}`}>
          {target.name}
        </h2>
        {bot?.title ? (
          <p className="mt-0.5 max-w-full truncate text-caption text-[var(--text-tertiary)]">
            {bot.title}
          </p>
        ) : null}
      </header>

      <div
        className="bs-inspector-scroll"
        data-testid={bot ? "bot-inspector-body" : "group-inspector-body"}
        onScroll={(event) => {
          const el = event.currentTarget;
          el.dataset.scrolled = el.scrollTop > 0 ? "true" : "false";
        }}
      >
        <div className="flex min-h-full flex-col gap-4 px-4">
          <section>
            {bot ? (
              <VncTakeoverView
                api={api}
                botId={bot.id}
                botName={bot.name}
                locale={locale}
                enterprisePaused={enterprisePaused}
                compact
              />
            ) : (
              <GroupMembers
                api={api}
                channelId={target.id}
                updatedAt={target.updatedAt}
                bots={bots}
                locale={locale}
              />
            )}
          </section>

          <section className="flex flex-1 flex-col">
            <SegmentedControl<InspectorTab>
              ariaLabel={target.name}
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
                target={target}
                bots={bots}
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
                  botId={bot?.id}
                  groupId={bot ? undefined : target.id}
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
