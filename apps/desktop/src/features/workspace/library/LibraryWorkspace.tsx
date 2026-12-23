import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button, Input, Modal } from "../../../components/ui";
import { formatAttachmentSize } from "../../../components/ui/FileGlyph";
import { translate, type AppMessageKey } from "../../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../../lib/api-client";
import { classifyAttachmentKind } from "../../../lib/attachments";
import type { Locale } from "../../../lib/theme";
import type {
  BotSummary,
  LibraryEntryBotView,
  LibraryEntryView,
  LibraryListResponse,
  LibraryScope,
  LibraryScopeCounts,
  LibrarySort,
  PreviewDocumentTarget,
} from "../../../lib/types";
import {
  accountInitials,
  downloadLibraryEntry,
  inferEntryMimeType,
  isLibraryArchive,
  materializeEntryIfNeeded,
  readLibraryPreference,
  writeLibraryPreference,
} from "./library-helpers";
import type { LibraryAction } from "./LibraryEntryActions";
import { LibraryGridView } from "./LibraryGridView";
import { LibraryLinkDialog } from "./LibraryLinkDialog";
import { LibraryListView } from "./LibraryListView";
import { LibraryNewNoteDialog } from "./LibraryNewNoteDialog";
import { LibrarySidebar } from "./LibrarySidebar";
import { LibraryTagDialog } from "./LibraryTagDialog";
import { LibraryToolbar } from "./LibraryToolbar";
import "./library.css";

type LoadMode = "first" | "refresh" | "more";

export interface LibraryWorkspaceProps {
  api: WorkspaceApi | null;
  bots: readonly BotSummary[];
  locale: Locale;
  accountName?: string;
  initialScope?: LibraryScope;
  enterprisePaused: boolean;
  refreshSeq: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenChannel?: (channelId: string, messageId?: string) => void;
  onStartGo?: (entry?: LibraryEntryView) => void;
}

export function LibraryWorkspace({
  api,
  bots,
  locale,
  accountName = "Me",
  initialScope = "all",
  enterprisePaused,
  refreshSeq,
  onPreviewDocument,
  onOpenOutcome,
  onOpenChannel,
  onStartGo,
}: LibraryWorkspaceProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const account = useMemo(
    () => ({
      name: accountName.trim() || "Me",
      initials: accountInitials(accountName),
    }),
    [accountName],
  );

  const [scope, setScope] = useState<LibraryScope>(initialScope);
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [selectedTags, setSelectedTags] = useState<string[]>([]);
  const [botId, setBotId] = useState("");
  const [hiddenBotIds, setHiddenBotIds] = useState<string[]>([]);
  const [sort, setSort] = useState<LibrarySort>("recent");
  const [viewMode, setViewMode] = useState<"list" | "grid">(
    readLibraryPreference("botseat.library.viewMode", "list") === "grid" ? "grid" : "list",
  );
  const [collapsed, setCollapsed] = useState(
    readLibraryPreference("botseat.library.sidebarCollapsed", "0") === "1",
  );
  const [narrow, setNarrow] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 839px)").matches
      : false,
  );
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [recentExpanded, setRecentExpanded] = useState(false);
  const [recentItems, setRecentItems] = useState<LibraryEntryView[]>([]);
  const [page, setPage] = useState<LibraryListResponse | null>(null);
  const [scopeCounts, setScopeCounts] = useState<LibraryScopeCounts | null>(null);
  const [loading, setLoading] = useState(true);
  const [failedLoad, setFailedLoad] = useState<LoadMode | null>(null);
  const [downloadOnly, setDownloadOnly] = useState<LibraryEntryView | null>(null);
  const [deleting, setDeleting] = useState<LibraryEntryView | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [tagEntry, setTagEntry] = useState<LibraryEntryView | null>(null);
  const [linkEntry, setLinkEntry] = useState<LibraryEntryView | null>(null);
  const [newNoteOpen, setNewNoteOpen] = useState(false);

  // Forward-to-bot modal state (supports archived bot files + active files)
  const [forwardTarget, setForwardTarget] = useState<LibraryEntryView | null>(null);
  const [selectedBotId, setSelectedBotId] = useState("");
  const [forwardNote, setForwardNote] = useState("");
  const [forwarding, setForwarding] = useState(false);
  const [forwardError, setForwardError] = useState<string | null>(null);

  const forwardableBots = useMemo(
    () => bots.filter((b) => b.status !== "archived"),
    [bots],
  );

  const requestSequence = useRef(0);
  const recentSequence = useRef(0);
  const preferencesSequence = useRef(0);
  const preferencesInFlight = useRef(0);
  const inFlight = useRef<AbortController | null>(null);
  const pageRef = useRef(page);
  pageRef.current = page;
  const botIdRef = useRef(botId);
  botIdRef.current = botId;
  const hiddenBotIdsRef = useRef(hiddenBotIds);
  hiddenBotIdsRef.current = hiddenBotIds;

  useEffect(() => {
    if (!forwardTarget) return;
    if (!forwardableBots.some((b) => b.id === selectedBotId)) {
      setSelectedBotId(forwardableBots[0]?.id ?? "");
    }
  }, [forwardTarget, forwardableBots, selectedBotId]);

  const load = useCallback(
    async (mode: LoadMode = "refresh") => {
      if (!api?.listLibraryEntries) {
        setLoading(false);
        return;
      }
      const sequence = ++requestSequence.current;
      inFlight.current?.abort();
      const controller = new AbortController();
      inFlight.current = controller;
      const current = pageRef.current;
      let cursor = mode === "more" ? (current?.nextCursor ?? undefined) : undefined;
      setLoading(true);
      setFailedLoad(null);

      try {
        const options = {
          scope,
          q: debouncedQuery || undefined,
          tags: selectedTags,
          botId: botId || undefined,
          sort,
          limit:
            mode === "refresh"
              ? Math.min(100, Math.max(40, current?.items.length ?? 0))
              : 40,
          signal: controller.signal,
        };
        let result: LibraryListResponse;
        let append = mode === "more";
        try {
          result = await api.listLibraryEntries({ ...options, cursor });
          while (
            mode === "refresh" &&
            result.nextCursor &&
            result.items.length < (current?.items.length ?? 0) &&
            !controller.signal.aborted
          ) {
            cursor = result.nextCursor;
            const next = await api.listLibraryEntries({ ...options, cursor });
            result = { ...next, items: [...result.items, ...next.items] };
          }
        } catch (cause) {
          if (
            !cursor ||
            !(cause instanceof BotSeatApiError) ||
            (cause.code !== "invalid_library_cursor" && cause.code !== "invalid_request")
          ) {
            throw cause;
          }
          result = await api.listLibraryEntries(options);
          append = false;
        }
        if (sequence !== requestSequence.current) return;
        if (result.hiddenBotIds !== undefined && preferencesInFlight.current === 0) {
          setHiddenBotIds(result.hiddenBotIds);
        }
        setScopeCounts(result.scopeCounts);
        setPage(
          append && current
            ? {
                ...result,
                items: [
                  ...new Map(
                    [...current.items, ...result.items].map((item) => [item.id, item]),
                  ).values(),
                ],
              }
            : result,
        );
      } catch {
        if (sequence === requestSequence.current && !controller.signal.aborted) {
          setFailedLoad(mode);
        }
      } finally {
        if (sequence === requestSequence.current) {
          setLoading(false);
        }
      }
    },
    [api, botId, debouncedQuery, scope, selectedTags, sort],
  );

  const loadRecent = useCallback(async () => {
    if (!api?.listLibraryRecent) return;
    const sequence = ++recentSequence.current;
    try {
      const result = await api.listLibraryRecent(15);
      if (sequence === recentSequence.current) {
        setRecentItems(result.items);
      }
    } catch {
      return;
    }
  }, [api]);

  useEffect(() => {
    const timer = window.setTimeout(() => setDebouncedQuery(query.trim()), 250);
    return () => window.clearTimeout(timer);
  }, [query]);

  useEffect(() => {
    setPage(null);
    void load("first");
  }, [load]);

  const refresh = useRef(() => {});
  refresh.current = () => {
    void load();
    void loadRecent();
  };

  const lastRefreshSeq = useRef(refreshSeq);
  useEffect(() => {
    if (refreshSeq !== lastRefreshSeq.current) {
      refresh.current();
    }
    lastRefreshSeq.current = refreshSeq;
  }, [refreshSeq]);

  useEffect(() => {
    setScope(initialScope);
  }, [initialScope]);

  useEffect(() => {
    const refreshVisible = () => {
      if (document.visibilityState !== "hidden") refresh.current();
    };
    window.addEventListener("focus", refreshVisible);
    const timer = window.setInterval(refreshVisible, 30_000);
    void loadRecent();
    return () => {
      ++requestSequence.current;
      ++recentSequence.current;
      inFlight.current?.abort();
      window.removeEventListener("focus", refreshVisible);
      window.clearInterval(timer);
    };
  }, [loadRecent]);

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const media = window.matchMedia("(max-width: 839px)");
    const update = () => {
      setNarrow(media.matches);
      setDrawerOpen(false);
    };
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);

  const entryBots = useMemo(() => {
    const byId = new Map<string, LibraryEntryBotView>();
    for (const bot of bots) {
      byId.set(bot.id, {
        id: bot.id,
        name: bot.name,
        avatarColor: bot.color ?? "",
        icon: bot.icon,
        avatarUrl: bot.avatarUrl,
        hasAvatar: Boolean(bot.avatarUrl),
        updatedAt: bot.updatedAt ?? "",
      });
    }
    for (const entry of page?.items ?? []) {
      if (entry.bot) byId.set(entry.bot.id, entry.bot);
    }
    return [...byId.values()];
  }, [bots, page?.items]);

  const clearFilters = () => {
    setSelectedTags([]);
    setQuery("");
    setBotId("");
  };

  const persistHiddenBots = useCallback(
    async (next: string[], unselectBotId?: string) => {
      if (!api?.updateLibraryPreferences) return;
      const previous = hiddenBotIdsRef.current;
      const sequence = ++preferencesSequence.current;
      preferencesInFlight.current += 1;
      setActionError(null);
      setHiddenBotIds(next);
      try {
        const saved = await api.updateLibraryPreferences(next);
        if (sequence !== preferencesSequence.current) return;
        setHiddenBotIds(saved.hiddenBotIds);
        if (unselectBotId && botIdRef.current === unselectBotId) {
          setBotId("");
        } else {
          refresh.current();
        }
      } catch {
        if (sequence !== preferencesSequence.current) return;
        setHiddenBotIds(previous);
        setActionError(t("libraryUpdateFailed"));
      } finally {
        preferencesInFlight.current -= 1;
      }
    },
    [api, t],
  );

  const toggleHiddenBot = useCallback(
    (targetBotId: string) => {
      const current = hiddenBotIdsRef.current;
      const isHidden = current.includes(targetBotId);
      const next = isHidden
        ? current.filter((id) => id !== targetBotId)
        : [...current, targetBotId];
      void persistHiddenBots(next, isHidden ? undefined : targetBotId);
    },
    [persistHiddenBots],
  );

  const showAllBots = useCallback(() => {
    if (hiddenBotIdsRef.current.length === 0) return;
    void persistHiddenBots([]);
  }, [persistHiddenBots]);

  const handleAction = async (entry: LibraryEntryView, action: LibraryAction) => {
    if (!api) return;
    setActionError(null);
    setActionNotice(null);
    try {
      if (action === "preview") {
        if (entry.archivedAt && !entry.trashedAt) {
          await downloadLibraryEntry(api, entry);
          return;
        }
        if (isLibraryArchive(entry)) {
          await downloadLibraryEntry(api, entry);
          return;
        }
        if (entry.kind === "note" && entry.outcomeId) {
          if (onOpenOutcome) {
            onOpenOutcome(entry.outcomeId);
          } else {
            onPreviewDocument?.({
              id: entry.id,
              libraryItemId: entry.id,
              name: entry.title,
              mimeType: "text/markdown",
              textContent: entry.searchSnippet || entry.title,
            });
          }
        } else {
          const target = await materializeEntryIfNeeded(api, entry);
          if (!target.assetSha256 && target.outputFileUrl) {
            setDownloadOnly(target);
            return;
          }
          const toEntryPreviewTarget = (item: LibraryEntryView): PreviewDocumentTarget => ({
            id: item.id,
            libraryItemId: item.id,
            assetSha256: item.assetSha256 ?? undefined,
            name: item.file?.fileName ?? item.title,
            mimeType: inferEntryMimeType(item),
            sizeLabel:
              item.file && item.file.byteSize > 0
                ? formatAttachmentSize(item.file.byteSize)
                : undefined,
            sourceLabel: item.searchSnippet || undefined,
          });
          const activeTarget = toEntryPreviewTarget(target);
          const sourceEntries = page?.items.some((item) => item.id === entry.id)
            ? page.items
            : recentItems.some((item) => item.id === entry.id)
              ? recentItems
              : [target];
          const gallery =
            classifyAttachmentKind(activeTarget.name, activeTarget.mimeType) === "image"
              ? sourceEntries.flatMap((item) => {
                  if (item.id === target.id) return [activeTarget];
                  if (
                    (item.archivedAt && !item.trashedAt) ||
                    isLibraryArchive(item) ||
                    (item.kind === "note" && item.outcomeId) ||
                    (!item.assetSha256 && item.outputFileUrl)
                  ) {
                    return [];
                  }
                  const sibling = toEntryPreviewTarget(item);
                  return classifyAttachmentKind(sibling.name, sibling.mimeType) === "image"
                    ? [sibling]
                    : [];
                })
              : undefined;
          onPreviewDocument?.({
            ...activeTarget,
            gallery: gallery && gallery.length > 1 ? gallery : undefined,
          });
        }
        if (!entry.trashedAt && !entry.archivedAt && api.markLibraryEntryOpened) {
          await api.markLibraryEntryOpened(entry.id);
          void loadRecent();
          if (sort === "opened") void load();
        }
      } else if (action === "download") {
        await downloadLibraryEntry(api, entry);
      } else if (action === "source") {
        if (entry.channelAvailable && entry.channelId) {
          onOpenChannel?.(entry.channelId, entry.channelMessageId ?? undefined);
        }
      } else if (action === "tags") {
        if (!entry.trashedAt && !entry.archivedAt) setTagEntry(entry);
      } else if (action === "link") {
        if (!entry.trashedAt && !entry.archivedAt) setLinkEntry(entry);
      } else if (action === "go") {
        const target = await materializeEntryIfNeeded(api, entry);
        if (onStartGo) {
          onStartGo(target);
        } else if (api.forwardLibraryItem && forwardableBots.length > 0) {
          setForwardTarget(target);
          setSelectedBotId(forwardableBots[0]?.id ?? "");
          setForwardNote("");
          setForwardError(null);
        }
      } else if (action === "forward") {
        setForwardTarget(entry);
        setSelectedBotId(forwardableBots[0]?.id ?? "");
        setForwardNote("");
        setForwardError(null);
      } else if (action === "pin") {
        if (api.setLibraryEntryPinned) {
          await api.setLibraryEntryPinned(entry.id, !entry.pinnedAt);
        } else {
          await api.updateLibraryItem(entry.id, { pinned: !entry.pinnedAt });
        }
        void load();
      } else if (action === "trash") {
        if (api.trashLibraryEntry) {
          await api.trashLibraryEntry(entry.id);
        } else {
          await api.updateLibraryItem(entry.id, { trashed: true, pinned: false });
        }
        refresh.current();
      } else if (action === "restore") {
        if (api.restoreLibraryEntry) {
          await api.restoreLibraryEntry(entry.id);
        } else {
          await api.updateLibraryItem(entry.id, { trashed: false });
        }
        refresh.current();
      } else if (action === "delete" && entry.canDeletePermanently) {
        setDeleting(entry);
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    }
  };

  const openEntry = (entry: LibraryEntryView) => {
    void handleAction(
      entry,
      entry.kind === "note" ||
        entry.assetSha256 ||
        entry.assetRef ||
        entry.canMaterialize ||
        entry.outputFileUrl
        ? "preview"
        : "source",
    );
  };

  const handleForwardSubmit = async () => {
    if (!api?.forwardLibraryItem || !forwardTarget || !selectedBotId || forwarding) return;
    setForwarding(true);
    setForwardError(null);
    try {
      await api.forwardLibraryItem(
        forwardTarget.id,
        selectedBotId,
        forwardNote.trim() || undefined,
      );
      const botName = forwardableBots.find((b) => b.id === selectedBotId)?.name ?? selectedBotId;
      setActionNotice(
        `${t("libraryForwardSuccessPrefix")}${botName}${t("libraryForwardSuccessSuffix")}`,
      );
      setActionError(null);
      setForwardTarget(null);
      refresh.current();
    } catch (err) {
      setForwardError(err instanceof Error ? err.message : t("error"));
    } finally {
      setForwarding(false);
    }
  };

  const changeScope = (next: LibraryScope) => {
    setDrawerOpen(false);
    if (next === scope) return;
    setScope(next);
    setSelectedTags([]);
  };

  const sidebarCollapsed = narrow ? !drawerOpen : collapsed;
  const hasFilters = Boolean(query || selectedTags.length || botId);
  const canForward = Boolean(api?.forwardLibraryItem && forwardableBots.length > 0);
  const EntryView = viewMode === "list" ? LibraryListView : LibraryGridView;

  return (
    <div className="library-workspace" data-materials-workspace="">
      <LibrarySidebar
        api={api}
        t={t}
        scope={scope}
        scopeCounts={scopeCounts}
        recentItems={recentItems}
        recentExpanded={recentExpanded}
        collapsed={sidebarCollapsed}
        disabled={enterprisePaused}
        onNewNote={() => setNewNoteOpen(true)}
        onScopeChange={changeScope}
        onRecentExpandedChange={setRecentExpanded}
        onOpenRecent={openEntry}
        onToggle={() => {
          if (narrow) {
            setDrawerOpen(!drawerOpen);
            return;
          }
          const next = !collapsed;
          setCollapsed(next);
          writeLibraryPreference("botseat.library.sidebarCollapsed", next ? "1" : "0");
        }}
      />

      <main className="library-main">
        <LibraryToolbar
          t={t}
          scope={scope}
          query={query}
          facets={page?.facets ?? []}
          selectedTags={selectedTags}
          bots={entryBots}
          botId={botId}
          hiddenBotIds={hiddenBotIds}
          sort={sort}
          viewMode={viewMode}
          onQueryChange={setQuery}
          onTagToggle={(tag) =>
            setSelectedTags((current) =>
              current.includes(tag)
                ? current.filter((value) => value !== tag)
                : [...current, tag],
            )
          }
          onClearFilters={() => setSelectedTags([])}
          onBotChange={setBotId}
          onToggleHiddenBot={toggleHiddenBot}
          onShowAllBots={showAllBots}
          onSortChange={setSort}
          onViewModeChange={(mode) => {
            setViewMode(mode);
            writeLibraryPreference("botseat.library.viewMode", mode);
          }}
        />

        <div className="library-results-scroll">
          {actionNotice && (
            <div role="status" className="library-notice-banner">
              {actionNotice}
            </div>
          )}
          {actionError && (
            <div role="alert" className="library-error-banner">
              {actionError}
            </div>
          )}

          {loading && !page && (
            <p className="library-state" role="status">
              {t("libraryLoadingMaterials")}
            </p>
          )}

          {failedLoad && (
            <div className="library-state" role="alert">
              <p>{t("libraryLoadFailed")}</p>
              <button type="button" onClick={() => void load(failedLoad)}>
                {t("retry")}
              </button>
            </div>
          )}

          {!loading && !failedLoad && page?.items.length === 0 && (
            <div className="library-state">
              <p>
                {hasFilters
                  ? t("libraryNoMatching")
                  : scope === "trash"
                    ? t("libraryTrashEmpty")
                    : scope === "archived"
                      ? t("libraryArchivedEmpty")
                      : t("libraryNoMaterialsYet")}
              </p>
              {hasFilters && (
                <button type="button" onClick={clearFilters}>
                  {t("libraryClearFilters")}
                </button>
              )}
            </div>
          )}

          {page && page.items.length > 0 && (
            <EntryView
              api={api}
              t={t}
              locale={locale}
              entries={page.items}
              bots={bots}
              account={account}
              disabled={enterprisePaused}
              canForward={canForward}
              onOpen={openEntry}
              onOpenOutcome={onOpenOutcome}
              onOpenEntry={openEntry}
              onAction={(entry, action) => void handleAction(entry, action)}
            />
          )}

          {page?.nextCursor && (
            <button
              type="button"
              className="library-load-more"
              disabled={loading}
              onClick={() => void load("more")}
            >
              {loading ? t("libraryLoadingMore") : t("libraryLoadMore")}
            </button>
          )}
        </div>
      </main>

      <LibraryTagDialog
        t={t}
        entry={tagEntry && !tagEntry.trashedAt ? tagEntry : null}
        onClose={() => setTagEntry(null)}
        onSave={async (tags) => {
          if (!api?.updateLibraryEntryTags || !tagEntry) return;
          await api.updateLibraryEntryTags(
            tagEntry.id,
            tags,
            tagEntry.outcomeRevision ?? undefined,
          );
          setTagEntry(null);
          void load();
        }}
      />

      <LibraryLinkDialog
        api={api}
        t={t}
        entry={linkEntry}
        open={linkEntry !== null}
        onOpenChange={(open) => {
          if (!open) setLinkEntry(null);
        }}
        onChanged={(updated) => {
          setLinkEntry(updated);
          void load();
        }}
      />

      <LibraryNewNoteDialog
        t={t}
        open={newNoteOpen}
        onOpenChange={setNewNoteOpen}
        onCreate={async (title, content) => {
          if (!api?.createLibraryNote) return;
          await api.createLibraryNote(title, content);
          refresh.current();
        }}
      />

      {/* Download-only fallback modal for oversized unmaterialized output files */}
      <Modal
        open={downloadOnly !== null}
        onOpenChange={(open) => {
          if (!open) setDownloadOnly(null);
        }}
        size="sm"
        title={downloadOnly?.title ?? ""}
        description={t("libraryDownloadOnlyDesc")}
        closeLabel={t("close")}
        footer={
          downloadOnly && (
            <Button
              variant="primary"
              size="sm"
              onClick={() => {
                const target = downloadOnly;
                setDownloadOnly(null);
                void handleAction(target, "download");
              }}
            >
              {t("libraryDownloadFile")}
            </Button>
          )
        }
      >
        {downloadOnly?.file && (
          <p className="text-caption text-[var(--text-secondary)]">
            {formatAttachmentSize(downloadOnly.file.byteSize)} · {downloadOnly.file.mimeType}
          </p>
        )}
      </Modal>

      {/* Permanent deletion confirmation dialog */}
      <Modal
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) setDeleting(null);
        }}
        size="sm"
        title={t("libraryDeletePermanently")}
        description={t("libraryDeletePermanentlyConfirm")}
        closeLabel={t("close")}
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setDeleting(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              onClick={() => {
                if (!deleting || !api?.deleteLibraryEntryPermanently) return;
                void api
                  .deleteLibraryEntryPermanently(deleting.id)
                  .then(() => {
                    setDeleting(null);
                    refresh.current();
                  })
                  .catch(() => {
                    setDeleting(null);
                    setActionError(t("libraryUpdateFailed"));
                  });
              }}
            >
              {t("libraryDeletePermanently")}
            </Button>
          </>
        }
      >
        {deleting && (
          <p className="text-body-sm font-medium text-[var(--text-primary)] truncate">
            {deleting.title}
          </p>
        )}
      </Modal>

      {/* Forward File to Another Bot Modal */}
      <Modal
        open={Boolean(forwardTarget)}
        onOpenChange={(open) => {
          if (!open && !forwarding) {
            setForwardTarget(null);
            setForwardError(null);
          }
        }}
        size="sm"
        title={t("libraryForwardModalTitle")}
        description={t("libraryForwardModalDesc")}
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={forwarding}
              onClick={() => {
                setForwardTarget(null);
                setForwardError(null);
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={forwarding}
              disabled={!selectedBotId || forwarding || enterprisePaused}
              onClick={() => void handleForwardSubmit()}
            >
              {t("libraryForwardSubmitBtn")}
            </Button>
          </>
        }
      >
        <div className="space-y-3">
          {forwardTarget && (
            <div className="text-caption font-medium text-[var(--text-primary)] truncate">
              {forwardTarget.title}
            </div>
          )}

          {forwardableBots.length === 0 ? (
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("libraryForwardNoBots")}
            </p>
          ) : (
            <label className="block space-y-1">
              <span className="text-caption font-medium text-[var(--text-secondary)]">
                {t("libraryForwardTargetLabel")}
              </span>
              <select
                aria-label={t("libraryForwardTargetLabel")}
                value={selectedBotId}
                onChange={(e) => setSelectedBotId(e.target.value)}
                className="w-full h-9 px-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-body-sm text-[var(--text-primary)] outline-none"
              >
                {forwardableBots.map((bot) => (
                  <option key={bot.id} value={bot.id}>
                    {bot.name}
                  </option>
                ))}
              </select>
            </label>
          )}

          <Input
            label={t("libraryForwardNoteLabel")}
            value={forwardNote}
            onChange={(e) => setForwardNote(e.target.value)}
            placeholder={t("libraryForwardNotePlaceholder")}
          />

          {forwardError && (
            <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
              {forwardError}
            </p>
          )}
        </div>
      </Modal>
    </div>
  );
}
