import { useState, useEffect, useMemo, useRef, useCallback } from "react";
import { Button, Input, Modal, Select } from "../../../components/ui";
import { formatAttachmentSize } from "../../../components/ui/FileGlyph";
import { translate, type AppMessageKey } from "../../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../../lib/api-client";
import { classifyAttachmentKind } from "../../../lib/attachments";
import type { AppearanceMode, Locale } from "../../../lib/theme";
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
import { LibraryNoteEditor } from "./LibraryNoteEditor";
import { LibraryNavigation } from "./LibraryNavigation";
import { LibraryTagDialog } from "./LibraryTagDialog";
import { LibraryToolbar } from "./LibraryToolbar";
import "./library.css";

type FetchMode = "first" | "refresh" | "more";

const PAGE_BATCH_SIZE = 40;
const MAX_REFRESH_LIMIT = 100;
const SEARCH_DEBOUNCE_MS = 250;

export interface LibraryWorkspaceProps {
  api: WorkspaceApi | null;
  bots: readonly BotSummary[];
  locale: Locale;
  accountName?: string;
  initialScope?: LibraryScope;
  initialNoteId?: string | null;
  onInitialNoteConsumed?: () => void;
  appearance?: AppearanceMode;
  enterprisePaused: boolean;
  refreshSeq: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenChannel?: (channelId: string, messageId?: string) => void;
  onStartGo?: (entry?: LibraryEntryView) => void;
}

function computePageLimit(mode: FetchMode, loadedCount: number): number {
  if (mode !== "refresh") return PAGE_BATCH_SIZE;
  return Math.min(MAX_REFRESH_LIMIT, Math.max(PAGE_BATCH_SIZE, loadedCount));
}

function deduplicateById(
  head: readonly LibraryEntryView[],
  tail: readonly LibraryEntryView[],
): LibraryEntryView[] {
  const index = new Map<string, LibraryEntryView>();
  for (const row of head) index.set(row.id, row);
  for (const row of tail) index.set(row.id, row);
  return Array.from(index.values());
}

export function LibraryWorkspace({
  api,
  bots,
  locale,
  accountName = "Me",
  initialScope = "all",
  initialNoteId = null,
  onInitialNoteConsumed,
  appearance = "system",
  enterprisePaused,
  refreshSeq,
  onPreviewDocument,
  onOpenOutcome,
  onOpenChannel,
  onStartGo,
}: LibraryWorkspaceProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const ownerBadge = useMemo(
    () => ({
      name: accountName.trim() || "Me",
      initials: accountInitials(accountName),
    }),
    [accountName],
  );

  const [scope, setScope] = useState<LibraryScope>(initialScope);
  const [searchInput, setSearchInput] = useState("");
  const [appliedSearch, setAppliedSearch] = useState("");
  const [activeTags, setActiveTags] = useState<string[]>([]);
  const [activeBotId, setActiveBotId] = useState("");
  const [mutedBotIds, setMutedBotIds] = useState<string[]>([]);
  const [sortOrder, setSortOrder] = useState<LibrarySort>("recent");
  const [layoutMode, setLayoutMode] = useState<"list" | "grid">(
    readLibraryPreference("botseat.library.viewMode", "list") === "grid" ? "grid" : "list",
  );
  const [recentlyOpened, setRecentlyOpened] = useState<LibraryEntryView[]>([]);
  const [listing, setListing] = useState<LibraryListResponse | null>(null);
  const [counts, setCounts] = useState<LibraryScopeCounts | null>(null);
  const [busyLoading, setBusyLoading] = useState(true);
  const [failedMode, setFailedMode] = useState<FetchMode | null>(null);
  const [downloadFallbackEntry, setDownloadFallbackEntry] = useState<LibraryEntryView | null>(
    null,
  );
  const [pendingDeleteEntry, setPendingDeleteEntry] = useState<LibraryEntryView | null>(null);
  const [emptyTrashConfirmOpen, setEmptyTrashConfirmOpen] = useState(false);
  const [emptyingTrash, setEmptyingTrash] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [tagModalEntry, setTagModalEntry] = useState<LibraryEntryView | null>(null);
  const [linkModalEntry, setLinkModalEntry] = useState<LibraryEntryView | null>(null);
  const [activeNoteEntry, setActiveNoteEntry] = useState<LibraryEntryView | null>(null);
  const [newNoteOpen, setNewNoteOpen] = useState(false);

  // Forward-to-bot modal state
  const [forwardTarget, setForwardTarget] = useState<LibraryEntryView | null>(null);
  const [selectedBotId, setSelectedBotId] = useState("");
  const [forwardNote, setForwardNote] = useState("");
  const [forwarding, setForwarding] = useState(false);
  const [forwardError, setForwardError] = useState<string | null>(null);

  const forwardableBots = useMemo(
    () => bots.filter((bot) => bot.status !== "archived"),
    [bots],
  );

  const listSeqRef = useRef(0);
  const recentSeqRef = useRef(0);
  const prefSeqRef = useRef(0);
  const pendingPrefSavesRef = useRef(0);
  const activeAbortRef = useRef<AbortController | null>(null);
  const listingRef = useRef(listing);
  listingRef.current = listing;
  const activeBotIdRef = useRef(activeBotId);
  activeBotIdRef.current = activeBotId;
  const mutedBotIdsRef = useRef(mutedBotIds);
  mutedBotIdsRef.current = mutedBotIds;

  useEffect(() => {
    if (!forwardTarget) return;
    if (!forwardableBots.some((bot) => bot.id === selectedBotId)) {
      setSelectedBotId(forwardableBots[0]?.id ?? "");
    }
  }, [forwardTarget, forwardableBots, selectedBotId]);

  const fetchEntries = useCallback(
    async (mode: FetchMode = "refresh") => {
      if (!api?.listLibraryEntries) {
        setBusyLoading(false);
        return;
      }

      const seq = ++listSeqRef.current;
      activeAbortRef.current?.abort();
      const abortCtrl = new AbortController();
      activeAbortRef.current = abortCtrl;

      const snapshot = listingRef.current;
      const priorLength = snapshot?.items.length ?? 0;
      let cursor = mode === "more" ? (snapshot?.nextCursor ?? undefined) : undefined;

      setBusyLoading(true);
      setFailedMode(null);

      const queryParams = {
        scope,
        q: appliedSearch || undefined,
        tags: activeTags,
        botId: activeBotId || undefined,
        sort: sortOrder,
        limit: computePageLimit(mode, priorLength),
        signal: abortCtrl.signal,
      };

      try {
        let shouldAppend = mode === "more";
        let response: LibraryListResponse;

        try {
          response = await api.listLibraryEntries({ ...queryParams, cursor });
          while (
            mode === "refresh" &&
            response.nextCursor &&
            response.items.length < priorLength &&
            !abortCtrl.signal.aborted
          ) {
            cursor = response.nextCursor;
            const followUp = await api.listLibraryEntries({ ...queryParams, cursor });
            response = {
              ...followUp,
              items: [...response.items, ...followUp.items],
            };
          }
        } catch (err) {
          const staleCursor =
            Boolean(cursor) &&
            err instanceof BotSeatApiError &&
            (err.code === "invalid_library_cursor" || err.code === "invalid_request");
          if (!staleCursor) throw err;
          response = await api.listLibraryEntries(queryParams);
          shouldAppend = false;
        }

        if (seq !== listSeqRef.current) return;

        if (pendingPrefSavesRef.current === 0 && response.hiddenBotIds !== undefined) {
          setMutedBotIds(response.hiddenBotIds);
        }
        setCounts(response.scopeCounts);
        setListing(
          shouldAppend && snapshot
            ? { ...response, items: deduplicateById(snapshot.items, response.items) }
            : response,
        );
      } catch {
        if (seq === listSeqRef.current && !abortCtrl.signal.aborted) {
          setFailedMode(mode);
        }
      } finally {
        if (seq === listSeqRef.current) {
          setBusyLoading(false);
        }
      }
    },
    [activeBotId, activeTags, api, appliedSearch, scope, sortOrder],
  );

  const fetchRecent = useCallback(async () => {
    if (!api?.listLibraryRecent) return;
    const seq = ++recentSeqRef.current;
    try {
      const res = await api.listLibraryRecent(15);
      if (seq === recentSeqRef.current) {
        setRecentlyOpened(res.items);
      }
    } catch {
      // Ignore transient errors while refreshing recent list.
    }
  }, [api]);

  useEffect(() => {
    const handle = window.setTimeout(() => {
      setAppliedSearch(searchInput.trim());
    }, SEARCH_DEBOUNCE_MS);
    return () => window.clearTimeout(handle);
  }, [searchInput]);

  useEffect(() => {
    setListing(null);
    void fetchEntries("first");
  }, [fetchEntries]);

  const reloadAllRef = useRef(() => {});
  reloadAllRef.current = () => {
    void fetchEntries();
    void fetchRecent();
  };

  const prevRefreshSeqRef = useRef(refreshSeq);
  useEffect(() => {
    if (refreshSeq !== prevRefreshSeqRef.current) {
      reloadAllRef.current();
    }
    prevRefreshSeqRef.current = refreshSeq;
  }, [refreshSeq]);

  useEffect(() => {
    setScope(initialScope);
  }, [initialScope]);

  const onInitialNoteConsumedRef = useRef(onInitialNoteConsumed);
  onInitialNoteConsumedRef.current = onInitialNoteConsumed;

  useEffect(() => {
    if (!initialNoteId || !api?.getLibraryEntry) return;
    let active = true;
    void api
      .getLibraryEntry(initialNoteId)
      .then((entry) => {
        if (active && entry.kind === "note") {
          setActiveNoteEntry(entry);
          onInitialNoteConsumedRef.current?.();
        }
      })
      .catch(() => {
        if (active) onInitialNoteConsumedRef.current?.();
      });
    return () => {
      active = false;
    };
  }, [api, initialNoteId]);

  useEffect(() => {
    const syncWhenVisible = () => {
      if (document.visibilityState !== "hidden") {
        reloadAllRef.current();
      }
    };
    window.addEventListener("focus", syncWhenVisible);
    const intervalId = window.setInterval(syncWhenVisible, 30_000);
    void fetchRecent();
    return () => {
      ++listSeqRef.current;
      ++recentSeqRef.current;
      activeAbortRef.current?.abort();
      window.removeEventListener("focus", syncWhenVisible);
      window.clearInterval(intervalId);
    };
  }, [fetchRecent]);

  const botDirectory = useMemo(() => {
    const map = new Map<string, LibraryEntryBotView>();
    for (const bot of bots) {
      map.set(bot.id, {
        id: bot.id,
        name: bot.name,
        avatarColor: bot.color ?? "",
        icon: bot.icon,
        avatarUrl: bot.avatarUrl,
        hasAvatar: Boolean(bot.avatarUrl),
        updatedAt: bot.updatedAt ?? "",
      });
    }
    for (const item of listing?.items ?? []) {
      if (item.bot) map.set(item.bot.id, item.bot);
    }
    return Array.from(map.values());
  }, [bots, listing?.items]);

  const resetAllFilters = () => {
    setActiveTags([]);
    setSearchInput("");
    setActiveBotId("");
  };

  const toggleTagSelection = (tagKey: string) => {
    setActiveTags((prev) =>
      prev.includes(tagKey) ? prev.filter((item) => item !== tagKey) : [...prev, tagKey],
    );
  };

  const saveMutedBots = useCallback(
    async (nextIds: string[], clearSelectedId?: string) => {
      if (!api?.updateLibraryPreferences) return;
      const rollbackIds = mutedBotIdsRef.current;
      const seq = ++prefSeqRef.current;
      pendingPrefSavesRef.current += 1;
      setActionError(null);
      setMutedBotIds(nextIds);
      try {
        const persisted = await api.updateLibraryPreferences(nextIds);
        if (seq !== prefSeqRef.current) return;
        setMutedBotIds(persisted.hiddenBotIds);
        if (clearSelectedId && activeBotIdRef.current === clearSelectedId) {
          setActiveBotId("");
        } else {
          reloadAllRef.current();
        }
      } catch {
        if (seq !== prefSeqRef.current) return;
        setMutedBotIds(rollbackIds);
        setActionError(t("libraryUpdateFailed"));
      } finally {
        pendingPrefSavesRef.current -= 1;
      }
    },
    [api, t],
  );

  const toggleBotHiddenState = useCallback(
    (id: string) => {
      const existing = mutedBotIdsRef.current;
      const currentlyMuted = existing.includes(id);
      const updated = currentlyMuted
        ? existing.filter((entryId) => entryId !== id)
        : [...existing, id];
      void saveMutedBots(updated, currentlyMuted ? undefined : id);
    },
    [saveMutedBots],
  );

  const unhideAllBots = useCallback(() => {
    if (mutedBotIdsRef.current.length === 0) return;
    void saveMutedBots([]);
  }, [saveMutedBots]);

  const handleAction = async (entry: LibraryEntryView, action: LibraryAction) => {
    if (!api) return;
    setActionError(null);
    setActionNotice(null);
    try {
      if (action === "preview") {
        if (entry.kind === "note") {
          setActiveNoteEntry(entry);
        } else if (entry.archivedAt && !entry.trashedAt) {
          await downloadLibraryEntry(api, entry);
          return;
        } else if (isLibraryArchive(entry)) {
          await downloadLibraryEntry(api, entry);
          return;
        } else {
          const target = await materializeEntryIfNeeded(api, entry);
          if (!target.assetSha256 && target.outputFileUrl) {
            setDownloadFallbackEntry(target);
            return;
          }
          const toPreviewTarget = (item: LibraryEntryView): PreviewDocumentTarget => ({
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
          const activeTarget = toPreviewTarget(target);
          const pool = listing?.items.some((item) => item.id === entry.id)
            ? listing.items
            : recentlyOpened.some((item) => item.id === entry.id)
              ? recentlyOpened
              : [target];
          const gallery =
            classifyAttachmentKind(activeTarget.name, activeTarget.mimeType) === "image"
              ? pool.flatMap((item) => {
                  if (item.id === target.id) return [activeTarget];
                  if (
                    (item.archivedAt && !item.trashedAt) ||
                    isLibraryArchive(item) ||
                    (item.kind === "note" && item.outcomeId) ||
                    (!item.assetSha256 && item.outputFileUrl)
                  ) {
                    return [];
                  }
                  const sibling = toPreviewTarget(item);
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
          void fetchRecent();
          if (sortOrder === "opened") void fetchEntries();
        }
      } else if (action === "download") {
        await downloadLibraryEntry(api, entry);
      } else if (action === "source") {
        if (entry.channelAvailable && entry.channelId) {
          onOpenChannel?.(entry.channelId, entry.channelMessageId ?? undefined);
        }
      } else if (action === "tags") {
        if (!entry.trashedAt && !entry.archivedAt) setTagModalEntry(entry);
      } else if (action === "link") {
        if (!entry.trashedAt && !entry.archivedAt) setLinkModalEntry(entry);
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
        void fetchEntries();
      } else if (action === "trash") {
        if (api.trashLibraryEntry) {
          await api.trashLibraryEntry(entry.id);
        } else {
          await api.updateLibraryItem(entry.id, { trashed: true, pinned: false });
        }
        reloadAllRef.current();
      } else if (action === "restore") {
        if (api.restoreLibraryEntry) {
          await api.restoreLibraryEntry(entry.id);
        } else {
          await api.updateLibraryItem(entry.id, { trashed: false });
        }
        reloadAllRef.current();
      } else if (action === "delete" && entry.canDeletePermanently) {
        setPendingDeleteEntry(entry);
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    }
  };

  const openEntry = (entry: LibraryEntryView) => {
    const canPreview = Boolean(
      entry.kind === "note" ||
        entry.assetSha256 ||
        entry.assetRef ||
        entry.canMaterialize ||
        entry.outputFileUrl,
    );
    void handleAction(entry, canPreview ? "preview" : "source");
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
      reloadAllRef.current();
    } catch (err) {
      setForwardError(err instanceof Error ? err.message : t("error"));
    } finally {
      setForwarding(false);
    }
  };

  const switchScope = (nextScope: LibraryScope) => {
    if (nextScope === scope) return;
    setScope(nextScope);
    setActiveTags([]);
  };

  const hasFilters = Boolean(searchInput || activeTags.length > 0 || activeBotId);
  const trashCount = counts?.trash ?? 0;
  const canEmptyTrash = Boolean(
    api?.emptyLibraryTrash &&
      (trashCount > 0 || (scope === "trash" && (listing?.items.length ?? 0) > 0)),
  );
  const emptyTrashDescription =
    !hasFilters && trashCount > 0
      ? `${t("libraryEmptyTrashConfirmPrefix")}${trashCount}${t("libraryEmptyTrashConfirmSuffix")}`
      : t("libraryEmptyTrashConfirmGeneric");

  const handleEmptyTrashConfirm = async () => {
    if (!api?.emptyLibraryTrash || emptyingTrash) return;
    setEmptyingTrash(true);
    setActionError(null);
    setActionNotice(null);
    try {
      await api.emptyLibraryTrash();
      setEmptyTrashConfirmOpen(false);
      setActionNotice(t("libraryEmptyTrashSuccess"));
      reloadAllRef.current();
    } catch (err) {
      setEmptyTrashConfirmOpen(false);
      setActionError(err instanceof Error ? err.message : t("libraryUpdateFailed"));
    } finally {
      setEmptyingTrash(false);
    }
  };

  const canForward = Boolean(api?.forwardLibraryItem && forwardableBots.length > 0);
  const entryViewProps = {
    api,
    t,
    locale,
    entries: listing?.items ?? [],
    bots,
    account: ownerBadge,
    disabled: enterprisePaused,
    canForward,
    onOpen: openEntry,
    onOpenOutcome,
    onOpenEntry: openEntry,
    onAction: (entry: LibraryEntryView, action: LibraryAction) => void handleAction(entry, action),
  };

  return (
    <div className="library-workspace" data-materials-workspace="">
      <LibraryNavigation
        api={api}
        t={t}
        scope={scope}
        scopeCounts={counts}
        recentItems={recentlyOpened}
        disabled={enterprisePaused}
        canEmptyTrash={canEmptyTrash}
        emptyingTrash={emptyingTrash}
        onEmptyTrash={api?.emptyLibraryTrash ? () => setEmptyTrashConfirmOpen(true) : undefined}
        onNewNote={() => setNewNoteOpen(true)}
        onScopeChange={switchScope}
        onOpenRecent={openEntry}
      />

      <main className="library-main">
        <LibraryToolbar
          t={t}
          query={searchInput}
          facets={listing?.facets ?? []}
          selectedTags={activeTags}
          bots={botDirectory}
          botId={activeBotId}
          hiddenBotIds={mutedBotIds}
          sort={sortOrder}
          viewMode={layoutMode}
          onQueryChange={setSearchInput}
          onTagToggle={toggleTagSelection}
          onClearFilters={() => setActiveTags([])}
          onBotChange={setActiveBotId}
          onToggleHiddenBot={toggleBotHiddenState}
          onShowAllBots={unhideAllBots}
          onSortChange={setSortOrder}
          onViewModeChange={(nextMode) => {
            setLayoutMode(nextMode);
            writeLibraryPreference("botseat.library.viewMode", nextMode);
          }}
        />

        <div className="library-results">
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

          {busyLoading && !listing && (
            <p className="library-state" role="status">
              {t("libraryLoadingMaterials")}
            </p>
          )}

          {failedMode && (
            <div className="library-state" role="alert">
              <p>{t("libraryLoadFailed")}</p>
              <button type="button" onClick={() => void fetchEntries(failedMode)}>
                {t("retry")}
              </button>
            </div>
          )}

          {!busyLoading && !failedMode && listing?.items.length === 0 && (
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
                <button type="button" onClick={resetAllFilters}>
                  {t("libraryClearFilters")}
                </button>
              )}
            </div>
          )}

          {listing && listing.items.length > 0 &&
            (layoutMode === "list" ? (
              <LibraryListView {...entryViewProps} />
            ) : (
              <LibraryGridView {...entryViewProps} />
            ))}

          {listing?.nextCursor && (
            <button
              type="button"
              className="library-load-more"
              disabled={busyLoading}
              onClick={() => void fetchEntries("more")}
            >
              {busyLoading ? t("libraryLoadingMore") : t("libraryLoadMore")}
            </button>
          )}
        </div>
      </main>

      <LibraryTagDialog
        t={t}
        entry={tagModalEntry && !tagModalEntry.trashedAt ? tagModalEntry : null}
        onClose={() => setTagModalEntry(null)}
        onSave={async (tags) => {
          if (!api?.updateLibraryEntryTags || !tagModalEntry) return;
          await api.updateLibraryEntryTags(
            tagModalEntry.id,
            tags,
            tagModalEntry.outcomeRevision ?? undefined,
          );
          setTagModalEntry(null);
          void fetchEntries();
        }}
      />

      <LibraryLinkDialog
        api={api}
        t={t}
        entry={linkModalEntry}
        open={linkModalEntry !== null}
        onOpenChange={(isOpen) => {
          if (!isOpen) setLinkModalEntry(null);
        }}
        onChanged={(updated) => {
          setLinkModalEntry(updated);
          setActiveNoteEntry((prev) =>
            prev && prev.id === updated.id
              ? {
                  ...prev,
                  ...updated,
                  noteContent: updated.noteContent ?? prev.noteContent,
                  syncToMemory: updated.syncToMemory ?? prev.syncToMemory,
                }
              : prev,
          );
          void fetchEntries();
        }}
      />

      <LibraryNoteEditor
        api={api}
        t={t}
        locale={locale}
        appearance={appearance}
        entry={activeNoteEntry}
        bots={bots}
        disabled={enterprisePaused}
        onClose={() => setActiveNoteEntry(null)}
        onEntryUpdated={(updated) => {
          setActiveNoteEntry((prev) => (prev && prev.id === updated.id ? updated : prev));
          setListing((prev) =>
            prev
              ? {
                  ...prev,
                  items: prev.items.map((item) => (item.id === updated.id ? updated : item)),
                }
              : prev,
          );
          reloadAllRef.current();
        }}
        onOpenLinkDialog={(note) => setLinkModalEntry(note)}
        onOpenOutcome={onOpenOutcome}
        onOpenChannel={onOpenChannel}
      />

      <LibraryNewNoteDialog
        t={t}
        locale={locale}
        appearance={appearance}
        api={api}
        open={newNoteOpen}
        onOpenChange={setNewNoteOpen}
        onCreate={async (title, content) => {
          if (!api?.createLibraryNote) return;
          await api.createLibraryNote(title, content);
          reloadAllRef.current();
        }}
      />

      <Modal
        open={downloadFallbackEntry !== null}
        onOpenChange={(isOpen) => {
          if (!isOpen) setDownloadFallbackEntry(null);
        }}
        size="sm"
        title={downloadFallbackEntry?.title ?? ""}
        description={t("libraryDownloadOnlyDesc")}
        closeLabel={t("close")}
        footer={
          downloadFallbackEntry && (
            <Button
              variant="primary"
              size="sm"
              onClick={() => {
                const target = downloadFallbackEntry;
                setDownloadFallbackEntry(null);
                void handleAction(target, "download");
              }}
            >
              {t("libraryDownloadFile")}
            </Button>
          )
        }
      >
        {downloadFallbackEntry?.file && (
          <p className="text-caption text-[var(--text-secondary)]">
            {[
              formatAttachmentSize(downloadFallbackEntry.file.byteSize),
              downloadFallbackEntry.file.mimeType,
            ]
              .filter(Boolean)
              .join(" · ")}
          </p>
        )}
      </Modal>

      <Modal
        open={pendingDeleteEntry !== null}
        onOpenChange={(isOpen) => {
          if (!isOpen) setPendingDeleteEntry(null);
        }}
        size="sm"
        title={t("libraryDeletePermanently")}
        description={t("libraryDeletePermanentlyConfirm")}
        closeLabel={t("close")}
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setPendingDeleteEntry(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              onClick={() => {
                if (!pendingDeleteEntry || !api?.deleteLibraryEntryPermanently) return;
                void api
                  .deleteLibraryEntryPermanently(pendingDeleteEntry.id)
                  .then(() => {
                    setPendingDeleteEntry(null);
                    reloadAllRef.current();
                  })
                  .catch(() => {
                    setPendingDeleteEntry(null);
                    setActionError(t("libraryUpdateFailed"));
                  });
              }}
            >
              {t("libraryDeletePermanently")}
            </Button>
          </>
        }
      >
        {pendingDeleteEntry && (
          <p className="truncate text-body-sm font-medium text-[var(--text-primary)]">
            {pendingDeleteEntry.title}
          </p>
        )}
      </Modal>

      <Modal
        open={emptyTrashConfirmOpen}
        onOpenChange={(isOpen) => {
          if (!isOpen && !emptyingTrash) setEmptyTrashConfirmOpen(false);
        }}
        size="sm"
        title={t("libraryEmptyTrashTitle")}
        description={emptyTrashDescription}
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              disabled={emptyingTrash}
              onClick={() => setEmptyTrashConfirmOpen(false)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger-solid"
              size="sm"
              loading={emptyingTrash}
              disabled={emptyingTrash || enterprisePaused}
              onClick={() => void handleEmptyTrashConfirm()}
            >
              {t("libraryEmptyTrashBtn")}
            </Button>
          </>
        }
      />

      <Modal
        open={Boolean(forwardTarget)}
        onOpenChange={(isOpen) => {
          if (!isOpen && !forwarding) {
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
            <div className="truncate text-caption font-medium text-[var(--text-primary)]">
              {forwardTarget.title}
            </div>
          )}

          {forwardableBots.length === 0 ? (
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("libraryForwardNoBots")}
            </p>
          ) : (
            <div className="block space-y-1">
              <span className="text-caption font-medium text-[var(--text-secondary)]">
                {t("libraryForwardTargetLabel")}
              </span>
              <Select
                variant="inspector"
                aria-label={t("libraryForwardTargetLabel")}
                value={selectedBotId}
                options={forwardableBots.map((bot) => ({ value: bot.id, label: bot.name }))}
                onValueChange={setSelectedBotId}
              />
            </div>
          )}

          <Input
            label={t("libraryForwardNoteLabel")}
            value={forwardNote}
            onChange={(ev) => setForwardNote(ev.target.value)}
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
