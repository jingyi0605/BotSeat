import {
  useCallback,
  useEffect,
  useState,
  useRef,
  type ComponentProps,
  type ReactNode,
} from "react";
import * as Dialog from "@radix-ui/react-dialog";
import {
  BookOpen,
  CalendarDays,
  FileText,
  FolderOpen,
  Search,
  Target,
  X,
} from "lucide-react";
import { SubscriptionDialog } from "../../components/CalendarSubscriptions";
import { Button, Select, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { reconcileHumanSummary } from "../../lib/outcome-wire";
import type { Locale } from "../../lib/theme";
import type { BotSummary, OutcomeRecord } from "../../lib/types";
import {
  GoalDashboard,
  GoalRows,
  GuidePanel,
  Heading,
  type GoalContext,
} from "./GoalDashboard";
import { PluginCards, usePluginActivity } from "./PluginActivity";
import { AllRecords } from "./AllRecords";
import { GoalCalendar } from "./GoalCalendar";
import { GoalRichContext, type GoalPreview } from "./GoalRichText";
import { Detail, goalStage } from "./GoalDetail";
import {
  groupGoals,
  isGoal,
  isPlanning,
  kinds,
  type RecordScope,
  goalSubTabs,
  sections,
  type GoalSection,
  type GoalTab,
} from "./goal-model";
import "./goals.css";

const sectionIcons = {
  goGoals: Target,
  goalCalendar: CalendarDays,
  goNotesTab: FileText,
  goLibraryTab: FolderOpen,
} as const;
const sectionTarget: Record<GoalSection, GoalTab> = {
  goGoals: "goalOverview",
  goalCalendar: "goalCalendar",
  goNotesTab: "notes",
  goLibraryTab: "library",
};
function sectionOf(tab: GoalTab): GoalSection {
  if (tab === "goalCalendar") return "goalCalendar";
  if (tab === "notes") return "goNotesTab";
  if (tab === "library") return "goLibraryTab";
  return "goGoals";
}
export interface OutcomesViewProps {
  preview?: GoalPreview;
  api: WorkspaceApi | null;
  locale?: Locale;
  enterprisePaused: boolean;
  bots?: BotSummary[];
  desktopHost?: boolean;
  collapsed?: boolean;
  activity?: ComponentProps<typeof GoalDashboard>["activity"];
  refreshSeq?: number;
  onPendingChange?: (counts: { goals: number; plugins?: number }) => void;
  initialId?: string | null;
  initialTab?: "goalOverview" | "goalCalendar" | "notes" | "library";
  /** Split-view Notes workspace rendered under the "Notes" top tab; hidden when absent. */
  notes?: ReactNode;
  /** Library workspace rendered under the "Library" top tab; the tab is hidden when absent. */
  library?: ReactNode;
  /** Open a linked Library note from a Goal detail view. */
  onOpenLibraryNote?: (entryId: string) => void;
}
export function OutcomesView({
  preview,
  api,
  locale = "zh-CN",
  enterprisePaused,
  bots = [],
  initialId,
  desktopHost,
  collapsed,
  activity,
  refreshSeq = 0,
  onPendingChange,
  initialTab = "goalOverview",
  notes,
  library,
  onOpenLibraryNote,
}: OutcomesViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [rows, setRows] = useState<OutcomeRecord[]>([]);
  const [selected, setSelected] = useState(initialId);
  const [detail, setDetail] = useState<OutcomeRecord>();
  const [tab, setTab] = useState<GoalTab>(
    initialTab === "library" && !library
      ? "goalOverview"
      : initialTab === "notes" && !notes
        ? "goalOverview"
        : initialTab,
  );
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState("");
  const [refresh, setRefresh] = useState(0);
  const [loading, setLoading] = useState(!!api);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  // Id whose latest detail refresh failed; its actions stay hidden until retried.
  const [detailFailed, setDetailFailed] = useState<string | null>(null);
  const [detailAttempt, setDetailAttempt] = useState(0);
  const disabled = enterprisePaused || saving || !api;

  const [guide, setGuide] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const [scope, setScope] = useState<RecordScope>("goalAll");
  const [now, setNow] = useState(() => new Date());
  const scroll = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLElement | null>(null);
  useEffect(() => {
    const interval = setInterval(() => setNow(new Date()), 60000);
    return () => clearInterval(interval);
  }, []);
  const id = selected;
  const selectedRef = useRef(id);
  selectedRef.current = id;
  const item = api?.getOutcome
    ? detail?.id === id
      ? detail
      : undefined
    : rows.find((o) => o.id === id);
  const searchText = query.trim().toLowerCase();
  const visible = rows.filter(
    (o) =>
      (!kind || (o.raw?.kind ?? "standard") === kind) &&
      (!searchText ||
        [o.title, o.contractSummary, o.raw?.summary, ...(o.raw?.tags ?? [])]
          .join(" ")
          .toLowerCase()
          .includes(searchText)),
  );
  const groups = groupGoals(visible, now);
  const external = usePluginActivity(
    api,
    !enterprisePaused && (tab === "goalOverview" || tab === "goalNeedsMe"),
    query,
    kind,
    refreshSeq,
    !enterprisePaused && !!onPendingChange,
  );
  const pendingGoals = kind || searchText
    ? groupGoals(rows, now).goalNeedsMe.length
    : groups.goalNeedsMe.length;
  useEffect(() => {
    if (!loading && !error) onPendingChange?.({ goals: pendingGoals, plugins: external.totalAttention });
  }, [loading, error, onPendingChange, pendingGoals, external.totalAttention]);
  const needsCount = groups.goalNeedsMe.length + external.attention.length;
  const records =
    scope === "goalWork"
      ? groups.goalWork
      : scope === "goalAll"
        ? visible
        : visible.filter(
            (o) =>
              isGoal(o) && (scope === "goAllGoals" || o.status === "accepted"),
          );
  const reload = useCallback(() => setRefresh((n) => n + 1), []);
  useEffect(() => {
    if (!api?.getOutcome) return;
    const sync = () => {
      setError("");
      setNow(new Date());
      reload();
    };
    window.addEventListener("focus", sync);
    window.addEventListener("online", sync);
    return () => {
      window.removeEventListener("focus", sync);
      window.removeEventListener("online", sync);
    };
  }, [api, reload]);
  useEffect(() => {
    if (!api) return;
    let current = true;
    void api
      .listOutcomes()
      .then((list) => {
        if (current) setRows(list);
      })
      .catch((e) => {
        if (current) setError(String(e));
      })
      .finally(() => {
        if (current) setLoading(false);
      });
    return () => {
      current = false;
    };
  }, [api, refresh, refreshSeq]);
  useEffect(() => {
    if (!api?.getOutcome || !id) return;
    let current = true;
    void api
      .getOutcome(id)
      .then((o) => {
        if (!current) return;
        setDetail(o);
        setDetailFailed(null);
      })
      .catch(() => {
        if (current) setDetailFailed(id);
      });
    return () => {
      current = false;
    };
  }, [api, id, refresh, detailAttempt]);
  // The list and dialog refresh independently. Correct an older summary whichever
  // request finishes first, and retain the corrected row after the dialog closes.
  useEffect(() => {
    if (!item || !api?.getOutcome) return;
    const row = rows.find((r) => r.id === item.id);
    if (!row) return;
    const updated = reconcileHumanSummary(row, item);
    if (updated !== row)
      setRows((list) => list.map((r) => r === row ? updated : r));
  }, [api, rows, item]);
  useEffect(() => {
    if (!api?.getOutcome || disabled) return;
    const pending =
      item?.raw?.planningActive ||
      (item?.status === "human_action_pending" &&
        item.raw?.workItems?.some(
          (w) =>
            w.contractRevisionId === item.raw?.contractRevision?.id &&
            w.executorType === "human" &&
            ["scheduled", "waiting_dependency"].includes(w.displayState),
        )) ||
      rows.some(
        (o) =>
          isPlanning(o) ||
          o.raw?.triageStatus === "pending" ||
          o.status === "running" ||
          (o.status === "scheduled" && o.raw?.kind === "standard"),
      );
    if (!pending) return;
    const timer = setTimeout(reload, 5000);
    return () => clearTimeout(timer);
  }, [api, rows, item, disabled, reload]);
  async function perform(work: () => Promise<OutcomeRecord>) {
    if (disabled) return false;
    setSaving(true);
    setError("");
    try {
      const result = await work();
      const accepted =
        result.id === item?.id &&
        goalStage(item) === "review" &&
        result.status === "accepted";
      if (accepted) {
        // Remove the pending row immediately, even if the list refresh is slow.
        setRows((list) => list.map((row) => (row.id === result.id ? result : row)));
      }
      // Ignore results for a record the user has already left.
      if (result.id === selectedRef.current) {
        if (accepted) setSelected(null);
        else setDetail(result);
        setDetailFailed(null);
      }
      reload();
      return true;
    } catch (e) {
      setError(String(e));
      return false;
    } finally {
      setSaving(false);
    }
  }
  function navigate(target: GoalTab, filter: RecordScope = "goalAll") {
    setTab(target);
    setSelected(null);
    setQuery("");
    setKind("");
    setScope(filter);
    if (scroll.current) scroll.current.scrollTop = 0;
  }
  function open(target: string) {
    if (!selected) trigger.current = document.activeElement as HTMLElement;
    setError("");
    setDetailFailed(null);
    setDetail(undefined);
    setSelected(target);
  }
  const childCounts = new Map<string, number>();
  for (const row of rows) {
    const parent = row.raw?.parentOutcomeId;
    if (parent) childCounts.set(parent, (childCounts.get(parent) ?? 0) + 1);
  }
  const retryDetail = () => setDetailAttempt((n) => n + 1);
  const related = (item: OutcomeRecord) => {
    const links = rows.filter(
      (o) =>
        o.id === item.raw?.parentOutcomeId ||
        o.raw?.parentOutcomeId === item.id,
    );
    if (!links.length) return undefined;
    return links.map((link) => (
      <Button
        key={link.id}
        size="sm"
        variant="ghost"
        onClick={() => open(link.id)}
      >
        {t(link.id === item.raw?.parentOutcomeId ? "goalSource" : "goalChild")}{" "}
        · {link.title}
      </Button>
    ));
  };
  const ctx: GoalContext = {
    all: rows,
    byId: new Map(rows.map((row) => [row.id, row])),
    childCounts,
    bots,
    locale,
    now,
    open,
    disabled,
    send: (o, command) => perform(() => api!.writeOutcome!(o.raw!, command)),
    saveDue: (o, day) => perform(() => api!.updateOutcomeDueDate(o.id, day)),
  };
  const alert = error && (
    <p className="go-error" role="alert">
      {error}
    </p>
  );
  const drag = desktopHost ? "" : undefined;
  const search = (
    <label className="go-search">
      <Search size={15} />
      <input
        placeholder={t("goalSearch")}
        aria-label={t("goalSearch")}
        value={query}
        onChange={(e) => setQuery(e.target.value)}
      />
      {query && (
        <button aria-label={t("close")} onClick={() => setQuery("")}>
          <X size={14} />
        </button>
      )}
    </label>
  );
  const filters = (
    <>
      {search}
      <Select
        className="go-select"
        aria-label={t("goKind")}
        value={kind}
        align="end"
        options={[
          { value: "", label: t("goAllKinds") },
          ...Object.entries(kinds).map(([key, name]) => ({ value: key, label: t(name) })),
        ]}
        onValueChange={setKind}
      />
      {tab === "goalCalendar" && api?.listCalendarFeeds && (
        <SubscriptionDialog
          api={api}
          locale={locale}
          disabled={enterprisePaused}
        />
      )}
    </>
  );
  const section = sectionOf(tab);
  const TitleIcon = sectionIcons[section];
  return (
    <div className="bs-goals" data-desktop-host={!!desktopHost}>
      <header
        className="go-header"
        data-tauri-drag-region={drag}
        data-desktop-host={desktopHost ? "true" : "false"}
        data-sidebar-collapsed={collapsed ? "true" : "false"}
        data-scrolled={scrolled || undefined}
      >
        <h1 data-tauri-drag-region={drag}>
          <TitleIcon size={17} strokeWidth={1.8} aria-hidden />
          {section === "goGoals" ? t("navOutcomes") : t(section)}
        </h1>
        <nav
          aria-label={t("navOutcomes")}
          className="go-nav"
          data-tauri-drag-region={drag}
        >
          {sections
            .filter((k) => (k !== "goLibraryTab" || library) && (k !== "goNotesTab" || notes))
            .map((k) => {
              const Icon = sectionIcons[k];
              return (
                <button
                  key={k}
                  onClick={() => {
                    if (sectionOf(tab) !== k) navigate(sectionTarget[k]);
                  }}
                  aria-pressed={sectionOf(tab) === k}
                >
                  <Icon size={14} strokeWidth={1.8} />
                  {t(k)}
                </button>
              );
            })}
        </nav>
        <div className="go-header-end" data-tauri-drag-region={drag} />
      </header>
      {tab === "notes" ? (
        <div className="go-notes-stage">{notes}</div>
      ) : (
        <div
          className="go-scroll"
          ref={scroll}
          onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 2)}
        >
          <div className="go-page">
            {tab === "library" ? library : (
            <>
              {tab !== "goalCalendar" && (
                <div className="go-subbar">
                  <nav aria-label={t("goGoals")} className="go-subnav">
                    {goalSubTabs.map((k) => (
                      <button
                        key={k}
                        onClick={() => tab !== k && navigate(k)}
                        aria-pressed={tab === k}
                      >
                        {t(k)}
                        {k === "goalNeedsMe" && needsCount > 0 && (
                          <span className="go-subnav-count" aria-hidden>{needsCount}</span>
                        )}
                      </button>
                    ))}
                  </nav>
                  <button
                    className="go-link go-guide-link"
                    aria-expanded={guide}
                    onClick={() => setGuide(!guide)}
                    title={t("goGuide")}
                  >
                    <BookOpen size={15} aria-hidden />
                    <span className="go-guide-label">{t("goGuide")}</span>
                    <span className="go-sr">
                      {t(guide ? "goCollapseGuide" : "goExpandGuide")}
                    </span>
                  </button>
                </div>
              )}
              {tab !== "goalCalendar" && guide && <GuidePanel locale={locale} />}
              {!id && alert}
              {external.error && (
                <p className="go-error" role="status">
                  {t("goExternalError")}
                </p>
              )}
              {tab === "goalNeedsMe" && (
                <div className="go-tools" data-view={tab}>
                  <Heading label={t("goAttention")} count={needsCount} />
                  {filters}
                </div>
              )}
              {loading && tab !== "goalCalendar" ? (
                <Spinner size={18} />
              ) : tab === "goalOverview" ? (
                <GoalDashboard
                  ctx={ctx}
                  groups={groups}
                  navigate={navigate}
                  activity={activity}
                  external={external}
                />
              ) : tab === "goalCalendar" ? (
                <GoalCalendar
                  items={visible}
                  ctx={ctx}
                  tools={filters}
                  loading={loading}
                  api={api}
                />
              ) : tab === "goalNeedsMe" ? (
                <section className="go-needs">
                  {groups.goalNeedsMe.length > 0 && (
                    <GoalRows items={groups.goalNeedsMe} ctx={ctx} />
                  )}
                  <PluginCards
                    ctx={ctx}
                    activity={external}
                    items={external.attention}
                  />
                  {!needsCount && (
                    <p className="go-empty">
                      {t(query || kind ? "goalEmpty" : "goNoAttention")}
                    </p>
                  )}
                </section>
              ) : (
                <AllRecords
                  ctx={ctx}
                  items={records}
                  search={search}
                  scope={scope}
                  resetScope={() => setScope("goalAll")}
                />
              )}
            </>
          )}
          </div>
        </div>
      )}
      <GoalRichContext.Provider value={{ locale, api, appearance: "system", ...preview }}>
        <Dialog.Root
          open={!!selected}
          onOpenChange={(v) => {
            if (!v) {
              setSelected(null);
              setError("");
              setDetailFailed(null);
            }
          }}
        >
          {/* Release the focus trap even when WebKit suspends exit animations in the background. */}
          {selected && (
            <Dialog.Portal>
              <Dialog.Overlay className="bs-dialog-overlay" />
              <Dialog.Content
                className="bs-dialog go-modal"
                aria-describedby={undefined}
                onCloseAutoFocus={(e) => {
                  if (trigger.current?.isConnected) {
                    e.preventDefault();
                    trigger.current.focus();
                  }
                }}
              >
                <Dialog.Title className="sr-only">{t("goDetail")}</Dialog.Title>
                <Dialog.Close className="go-modal-close" aria-label={t("close")}>
                  <X size={16} aria-hidden />
                </Dialog.Close>
                <div key={selected} className="go-modal-body">
                  {alert}
                  {api && item ? (
                    <Detail
                      item={item}
                      locale={locale}
                      api={api}
                      disabled={disabled}
                      perform={perform}
                      bots={bots}
                      related={related(item)}
                      unconfirmed={detailFailed === item.id}
                      onMessageSent={() => {
                        if (selectedRef.current === item.id) setSelected(null);
                      }}
                      onRetry={retryDetail}
                      onOpenLibraryNote={
                        onOpenLibraryNote
                          ? (entryId) => {
                              setSelected(null);
                              onOpenLibraryNote(entryId);
                            }
                          : undefined
                      }
                    />
                  ) : detailFailed && detailFailed === id ? (
                    <div className="go-notices" role="alert">
                      <p>{t("goUnconfirmed")}</p>
                      <Button size="sm" variant="secondary" onClick={retryDetail}>
                        {t("retry")}
                      </Button>
                    </div>
                  ) : (
                    !error &&
                    (loading || api?.getOutcome ? (
                      <Spinner size={16} />
                    ) : (
                      <p>{t("goalEmpty")}</p>
                    ))
                  )}
                </div>
              </Dialog.Content>
            </Dialog.Portal>
          )}
        </Dialog.Root>
      </GoalRichContext.Provider>
    </div>
  );
}
