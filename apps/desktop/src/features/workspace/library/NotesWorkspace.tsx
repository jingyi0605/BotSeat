import {
  BrainCircuit,
  CheckSquare,
  FileText,
  PanelLeftClose,
  PanelLeftOpen,
  Pin,
  Plus,
  Search,
  Target,
  Trash2,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button, Spinner, Tooltip } from "../../../components/ui";
import { translate, type AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { AppearanceMode, Locale } from "../../../lib/theme";
import type { BotSummary, LibraryEntryView } from "../../../lib/types";
import { LibraryLinkDialog } from "./LibraryLinkDialog";
import { LibraryNewNoteDialog } from "./LibraryNewNoteDialog";
import { LibraryNoteEditor } from "./LibraryNoteEditor";
import { libraryRelativeAge } from "./library-helpers";
import "./library.css";

export interface NotesWorkspaceProps {
  api: WorkspaceApi | null;
  bots?: BotSummary[];
  locale?: Locale;
  appearance?: AppearanceMode;
  enterprisePaused: boolean;
  refreshSeq?: number;
  initialNoteId?: string | null;
  onInitialNoteConsumed?: () => void;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenChannel?: (channelId: string, messageId?: string) => void;
}

/** Counts of linked to-dos and goals shown as quiet badges on each note row. */
function noteLinkCounts(entry: LibraryEntryView): { todos: number; goals: number } {
  const todos = new Set<string>();
  const goals = new Set<string>();
  for (const link of entry.linkedOutcomes ?? []) {
    if (link.relation === "self" || link.kind === "note") continue;
    (link.kind === "todo" ? todos : goals).add(link.id);
  }
  return { todos: todos.size, goals: goals.size };
}

function noteAgeRecency(at: string, now: number): "fresh" | "week" | "older" {
  const parsed = Date.parse(at);
  if (!Number.isFinite(parsed)) return "older";
  const hours = (now - parsed) / 3_600_000;
  if (hours < 24) return "fresh";
  if (hours < 24 * 7) return "week";
  return "older";
}

function cleanNoteSnippet(raw: string): string {
  return raw
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/^\s{0,3}#{1,6}\s+/gm, "")
    .replace(/^\s*[-*+]\s+\[[ xX]\]\s+/gm, "")
    .replace(/^\s*[-*+]\s+/gm, "")
    .replace(/^\s*>\s+/gm, "")
    .replace(/[*_`~]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

export function NotesWorkspace({
  api,
  bots = [],
  locale = "zh-CN",
  appearance,
  enterprisePaused,
  refreshSeq = 0,
  initialNoteId,
  onInitialNoteConsumed,
  onOpenOutcome,
  onOpenChannel,
}: NotesWorkspaceProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const [entries, setEntries] = useState<LibraryEntryView[]>([]);
  const [loading, setLoading] = useState(Boolean(api));
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [listCollapsed, setListCollapsed] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [selectedEntry, setSelectedEntry] = useState<LibraryEntryView | null>(null);
  const [newNoteOpen, setNewNoteOpen] = useState(false);
  const [linkEntry, setLinkEntry] = useState<LibraryEntryView | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const consumedInitialRef = useRef<string | null>(null);
  const expandBtnRef = useRef<HTMLButtonElement>(null);
  const collapseBtnRef = useRef<HTMLButtonElement>(null);
  const onInitialConsumedRef = useRef(onInitialNoteConsumed);
  onInitialConsumedRef.current = onInitialNoteConsumed;

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => setDebouncedQuery(query.trim()), 180);
    return () => window.clearTimeout(timer);
  }, [query]);

  const fetchNotes = useCallback(
    async (preferSelectId?: string | null) => {
      if (!api?.listLibraryEntries) {
        setEntries([]);
        setLoading(false);
        return;
      }
      setLoading((prev) => prev || entries.length === 0);
      setError(null);
      try {
        const res = await api.listLibraryEntries({
          scope: "notes",
          sort: "recent",
          q: debouncedQuery || undefined,
          limit: 100,
        });
        const list = res.items.filter((e) => e.kind === "note" && !e.trashedAt && !e.archivedAt);
        setEntries(list);
        setSelectedId((prev) => {
          if (preferSelectId && list.some((e) => e.id === preferSelectId)) return preferSelectId;
          if (prev && list.some((e) => e.id === prev)) return prev;
          return list[0]?.id ?? null;
        });
      } catch (err) {
        setError(err instanceof Error ? err.message : t("libraryLoadFailed"));
      } finally {
        setLoading(false);
      }
    },
    [api, debouncedQuery, t],
  );

  useEffect(() => {
    void fetchNotes();
  }, [fetchNotes, refreshSeq]);

  // Keep selectedEntry synced with the list (preserving hydrated noteContent/syncToMemory)
  useEffect(() => {
    if (!selectedId) {
      setSelectedEntry(null);
      return;
    }
    const found = entries.find((e) => e.id === selectedId);
    if (!found) return;
    setSelectedEntry((prev) => {
      if (prev && prev.id === found.id) {
        return {
          ...found,
          noteContent: found.noteContent ?? prev.noteContent,
          syncToMemory: found.syncToMemory !== undefined ? found.syncToMemory : prev.syncToMemory,
        };
      }
      return found;
    });
  }, [entries, selectedId]);

  // Handle deep-link from GoalDetail or external jump
  useEffect(() => {
    if (!initialNoteId) {
      consumedInitialRef.current = null;
      return;
    }
    if (consumedInitialRef.current === initialNoteId) return;
    const match = entries.find((e) => e.id === initialNoteId);
    if (match) {
      consumedInitialRef.current = initialNoteId;
      setSelectedId(match.id);
      setSelectedEntry(match);
      onInitialConsumedRef.current?.();
      return;
    }
    if (!api?.getLibraryEntry) return;
    let mounted = true;
    void api
      .getLibraryEntry(initialNoteId)
      .then((fresh) => {
        if (!mounted || fresh.kind !== "note") return;
        consumedInitialRef.current = initialNoteId;
        setSelectedId(fresh.id);
        setSelectedEntry(fresh);
        setEntries((prev) => (prev.some((e) => e.id === fresh.id) ? prev : [fresh, ...prev]));
        onInitialConsumedRef.current?.();
      })
      .catch(() => {});
    return () => {
      mounted = false;
    };
  }, [api, entries, initialNoteId]);

  const handleEntryUpdated = useCallback((updated: LibraryEntryView) => {
    setSelectedEntry(updated);
    setEntries((prev) => {
      const exists = prev.some((e) => e.id === updated.id);
      if (!exists) return [updated, ...prev];
      return prev.map((e) => (e.id === updated.id ? { ...e, ...updated } : e));
    });
  }, []);

  const handleTogglePin = async (entry: LibraryEntryView) => {
    if (!api?.updateLibraryItem || enterprisePaused || busyId) return;
    setBusyId(entry.id);
    try {
      const nextPinned = !entry.pinnedAt;
      await api.updateLibraryItem(entry.id, { pinned: nextPinned });
      handleEntryUpdated({
        ...entry,
        pinnedAt: nextPinned ? new Date().toISOString() : null,
      });
      void fetchNotes(selectedId);
    } finally {
      setBusyId(null);
    }
  };

  const handleTrashNote = async (entry: LibraryEntryView) => {
    if (!api?.updateLibraryItem || enterprisePaused || busyId) return;
    setBusyId(entry.id);
    try {
      await api.updateLibraryItem(entry.id, { trashed: true, pinned: false });
      const remaining = entries.filter((e) => e.id !== entry.id);
      setEntries(remaining);
      if (selectedId === entry.id) {
        const next = remaining[0] ?? null;
        setSelectedId(next?.id ?? null);
        setSelectedEntry(next);
      }
    } finally {
      setBusyId(null);
    }
  };

  const handleCreateNote = async (title: string, content: string) => {
    if (!api?.createLibraryNote) return;
    const created = await api.createLibraryNote(title, content);
    if (created?.id && api.getLibraryEntry) {
      try {
        const fresh = await api.getLibraryEntry(created.id);
        setSelectedId(fresh.id);
        setSelectedEntry(fresh);
        setEntries((prev) => [fresh, ...prev.filter((e) => e.id !== fresh.id)]);
        return;
      } catch {
        // fall through to list refresh
      }
    }
    await fetchNotes(created?.id ?? null);
  };

  // Hand focus across the collapse/expand controls so keyboard users never land on an inert pane.
  const setListCollapsedAndFocus = useCallback((collapsed: boolean) => {
    setListCollapsed(collapsed);
    window.requestAnimationFrame(() => {
      (collapsed ? expandBtnRef : collapseBtnRef).current?.focus({ preventScroll: true });
    });
  }, []);

  const expandListButton = useMemo(
    () => (
      <span
        className="notes-list-reveal"
        data-visible={listCollapsed ? "true" : "false"}
        aria-hidden={listCollapsed ? undefined : true}
        inert={!listCollapsed}
      >
        <span className="notes-list-reveal-inner">
          <Tooltip content={t("notesListExpand")} side="bottom">
            <button
              ref={expandBtnRef}
              type="button"
              className="library-note-icon-btn notes-list-toggle-btn"
              aria-label={t("notesListExpand")}
              aria-expanded={false}
              onClick={() => setListCollapsedAndFocus(false)}
            >
              <PanelLeftOpen size={15} aria-hidden />
            </button>
          </Tooltip>
        </span>
      </span>
    ),
    [listCollapsed, setListCollapsedAndFocus, t],
  );

  return (
    <div
      className="notes-workspace"
      data-list-collapsed={listCollapsed ? "true" : "false"}
    >
      {/* Left collapsible notes list: stays mounted so search and scroll survive, hidden from AT when collapsed */}
      <aside
        className="notes-list-pane"
        data-state={listCollapsed ? "closed" : "open"}
        aria-label={t("notesListLabel")}
        aria-hidden={listCollapsed ? true : undefined}
        inert={listCollapsed}
      >
          <div className="notes-list-toolbar">
            <label className="notes-list-search">
              <Search size={13} aria-hidden />
              <input
                type="search"
                value={query}
                onChange={(ev) => setQuery(ev.target.value)}
                placeholder={t("notesSearchPlaceholder")}
                aria-label={t("notesSearchPlaceholder")}
              />
              {query && (
                <button
                  type="button"
                  className="notes-list-search-clear"
                  aria-label={t("close")}
                  onClick={() => setQuery("")}
                >
                  <X size={12} aria-hidden />
                </button>
              )}
            </label>

            {!enterprisePaused && (
              <Tooltip content={t("libraryNewNoteBtn")} side="bottom">
                <button
                  type="button"
                  className="library-note-icon-btn"
                  aria-label={t("libraryNewNoteBtn")}
                  onClick={() => setNewNoteOpen(true)}
                >
                  <Plus size={15} aria-hidden />
                </button>
              </Tooltip>
            )}

            <Tooltip content={t("notesListCollapse")} side="bottom">
              <button
                ref={collapseBtnRef}
                type="button"
                className="library-note-icon-btn"
                aria-label={t("notesListCollapse")}
                aria-expanded={true}
                onClick={() => setListCollapsedAndFocus(true)}
              >
                <PanelLeftClose size={15} aria-hidden />
              </button>
            </Tooltip>
          </div>

          <div className="notes-list-scroll" role="listbox" aria-label={t("notesListLabel")}>
            {loading && entries.length === 0 ? (
              <div className="notes-list-state">
                <Spinner size={16} />
              </div>
            ) : error ? (
              <div className="notes-list-state is-error" role="alert">
                <span>{error}</span>
              </div>
            ) : entries.length === 0 ? (
              <div className="notes-list-state">
                <FileText size={20} aria-hidden />
                <span>{query ? t("goalEmpty") : t("notesEmptyTitle")}</span>
              </div>
            ) : (
              entries.map((entry) => {
                const isActive = entry.id === selectedId;
                const links = noteLinkCounts(entry);
                const snippet = cleanNoteSnippet(entry.searchSnippet || entry.noteContent || "");
                const age = libraryRelativeAge(
                  entry.updatedAt,
                  now,
                  locale,
                  t("libraryJustNow"),
                );
                const ageRecency = noteAgeRecency(entry.updatedAt, now);
                const hasMeta =
                  links.todos > 0 ||
                  links.goals > 0 ||
                  Boolean(entry.syncToMemory) ||
                  entry.tags.length > 0;
                return (
                  <div
                    key={entry.id}
                    className={isActive ? "notes-list-item is-active" : "notes-list-item"}
                    data-pinned={entry.pinnedAt ? "true" : undefined}
                    role="option"
                    aria-selected={isActive}
                  >
                    <button
                      type="button"
                      className="notes-list-item-main"
                      onClick={() => {
                        setSelectedId(entry.id);
                        setSelectedEntry(entry);
                      }}
                    >
                      <div className="notes-list-item-head">
                        {entry.pinnedAt && (
                          <Pin size={11} className="notes-list-pin-icon" aria-hidden />
                        )}
                        <span className="notes-list-item-title">
                          {entry.title || t("notesUntitled")}
                        </span>
                      </div>
                      <div className="notes-list-item-subrow">
                        <span className="notes-list-item-age" data-recency={ageRecency}>
                          {age}
                        </span>
                        {snippet && <span className="notes-list-item-snippet">{snippet}</span>}
                      </div>
                      {hasMeta && (
                        <div className="notes-list-item-meta">
                          {links.todos > 0 && (
                            <span
                              className="notes-list-item-badge"
                              data-kind="todo"
                              title={t("libraryNoteLinkedTodosTitle")}
                            >
                              <CheckSquare size={10} aria-hidden />
                              {links.todos}
                            </span>
                          )}
                          {links.goals > 0 && (
                            <span
                              className="notes-list-item-badge"
                              data-kind="goal"
                              title={t("libraryNoteLinkedGoalsTitle")}
                            >
                              <Target size={10} aria-hidden />
                              {links.goals}
                            </span>
                          )}
                          {entry.syncToMemory && (
                            <span
                              className="notes-list-item-badge"
                              data-kind="memory"
                              title={t("libraryNoteSyncMemoryLabel")}
                            >
                              <BrainCircuit size={10} aria-hidden />
                            </span>
                          )}
                          {entry.tags.slice(0, 2).map((tag) => (
                            <span key={tag} className="notes-list-item-tag">
                              #{tag}
                            </span>
                          ))}
                        </div>
                      )}
                    </button>

                    {!enterprisePaused && (
                      <div className="notes-list-item-actions">
                        <Tooltip
                          content={entry.pinnedAt ? t("libraryUnpinBtn") : t("libraryPinBtn")}
                          side="top"
                        >
                          <button
                            type="button"
                            className="notes-list-row-btn"
                            aria-label={entry.pinnedAt ? t("libraryUnpinBtn") : t("libraryPinBtn")}
                            disabled={busyId === entry.id}
                            onClick={(ev) => {
                              ev.stopPropagation();
                              void handleTogglePin(entry);
                            }}
                          >
                            <Pin size={12} aria-hidden />
                          </button>
                        </Tooltip>
                        <Tooltip content={t("libraryTrashBtn")} side="top">
                          <button
                            type="button"
                            className="notes-list-row-btn is-danger"
                            aria-label={t("libraryTrashBtn")}
                            disabled={busyId === entry.id}
                            onClick={(ev) => {
                              ev.stopPropagation();
                              void handleTrashNote(entry);
                            }}
                          >
                            <Trash2 size={12} aria-hidden />
                          </button>
                        </Tooltip>
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
      </aside>

      {/* Right inline note editor pane */}
      <section className="notes-detail-pane" aria-label={t("goNotesTab")}>
        {selectedEntry ? (
          <LibraryNoteEditor
            embedded
            api={api}
            t={t}
            locale={locale}
            appearance={appearance}
            entry={selectedEntry}
            bots={bots}
            disabled={enterprisePaused}
            headerStart={expandListButton}
            onClose={() => {}}
            onEntryUpdated={handleEntryUpdated}
            onOpenLinkDialog={setLinkEntry}
            onOpenOutcome={onOpenOutcome}
            onOpenChannel={onOpenChannel}
          />
        ) : (
          <div className="notes-detail-empty">
            {listCollapsed && (
              <div className="notes-detail-empty-top">{expandListButton}</div>
            )}
            <div className="notes-detail-empty-center">
              <FileText size={28} strokeWidth={1.5} aria-hidden />
              <h2>{entries.length === 0 ? t("notesEmptyTitle") : t("notesSelectPrompt")}</h2>
              {entries.length === 0 && <p>{t("notesEmptyDesc")}</p>}
              {!enterprisePaused && (
                <Button
                  type="button"
                  size="sm"
                  variant="primary"
                  leftIcon={<Plus size={14} aria-hidden />}
                  onClick={() => setNewNoteOpen(true)}
                >
                  {t("libraryNewNoteBtn")}
                </Button>
              )}
            </div>
          </div>
        )}
      </section>

      <LibraryNewNoteDialog
        t={t}
        locale={locale}
        appearance={appearance}
        api={api}
        open={newNoteOpen}
        onOpenChange={setNewNoteOpen}
        onCreate={handleCreateNote}
      />

      <LibraryLinkDialog
        api={api}
        t={t}
        entry={linkEntry}
        open={Boolean(linkEntry)}
        onOpenChange={(open) => {
          if (!open) setLinkEntry(null);
        }}
        onChanged={(updated) => {
          setLinkEntry(updated);
          const currentSelected = selectedEntry;
          handleEntryUpdated({
            ...updated,
            noteContent:
              currentSelected && currentSelected.id === updated.id
                ? currentSelected.noteContent
                : updated.noteContent,
            syncToMemory:
              currentSelected && currentSelected.id === updated.id
                ? currentSelected.syncToMemory
                : updated.syncToMemory,
          });
        }}
      />
    </div>
  );
}
