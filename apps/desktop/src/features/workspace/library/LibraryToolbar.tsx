import {
  ArrowDownWideNarrow,
  Check,
  ChevronDown,
  Eye,
  EyeOff,
  Grid2X2,
  List,
  Search,
} from "lucide-react";
import { useMemo, useState } from "react";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import { cn } from "../../../lib/cn";
import {
  LIBRARY_SORTS,
  type LibraryEntryBotView,
  type LibraryScope,
  type LibrarySort,
  type LibraryTagFacetView,
} from "../../../lib/types";
import { libraryTagLabel } from "./library-helpers";
import { LibraryPopover } from "./LibraryPopover";

const MAX_VISIBLE_TAG_PILLS = 8;

export interface LibraryToolbarProps {
  t: (key: AppMessageKey) => string;
  scope: LibraryScope;
  query: string;
  facets: readonly LibraryTagFacetView[];
  selectedTags: readonly string[];
  bots: readonly LibraryEntryBotView[];
  botId: string;
  hiddenBotIds: readonly string[];
  sort: LibrarySort;
  viewMode: "list" | "grid";
  onViewModeChange: (mode: "list" | "grid") => void;
  onSortChange: (sort: LibrarySort) => void;
  onQueryChange: (value: string) => void;
  onTagToggle: (tag: string) => void;
  onClearFilters: () => void;
  onBotChange: (botId: string) => void;
  onToggleHiddenBot: (botId: string) => void;
  onShowAllBots: () => void;
}

function resolveScopeHeading(scope: LibraryScope, t: (key: AppMessageKey) => string): string {
  switch (scope) {
    case "all":
      return t("libraryScopeAll");
    case "notes":
      return t("libraryScopeNotes");
    case "user_sent":
      return t("libraryScopeUserSent");
    case "bot_sent":
      return t("libraryScopeBotSent");
    case "archived":
      return t("libraryScopeArchived");
    case "trash":
      return t("libraryScopeTrash");
  }
}

function resolveSortCaption(sort: LibrarySort, t: (key: AppMessageKey) => string): string {
  switch (sort) {
    case "recent":
      return t("librarySortRecent");
    case "created":
      return t("librarySortCreated");
    case "opened":
      return t("librarySortOpened");
  }
}

function BotFilterMenu({
  t,
  bots,
  selectedBotId,
  hiddenIds,
  onPickBot,
  onToggleHide,
  onRevealAll,
}: {
  t: (key: AppMessageKey) => string;
  bots: readonly LibraryEntryBotView[];
  selectedBotId: string;
  hiddenIds: readonly string[];
  onPickBot: (id: string) => void;
  onToggleHide: (id: string) => void;
  onRevealAll: () => void;
}) {
  const [menuOpen, setMenuOpen] = useState(false);

  const hiddenLookup = useMemo(() => new Set(hiddenIds), [hiddenIds]);
  const chosenBot = useMemo(
    () => bots.find((entry) => entry.id === selectedBotId) ?? null,
    [bots, selectedBotId],
  );
  const triggerCaption = chosenBot ? chosenBot.name : t("libraryAllBots");

  const choose = (id: string) => {
    onPickBot(id);
    setMenuOpen(false);
  };

  return (
    <LibraryPopover
      open={menuOpen}
      onOpenChange={setMenuOpen}
      align="end"
      className="library-bot-filter-popover"
      trigger={({ toggle }) => (
        <button
          type="button"
          aria-label={t("libraryBotFilterAria")}
          aria-expanded={menuOpen}
          className={cn("library-bot-filter-trigger", selectedBotId && "is-active")}
          onClick={toggle}
        >
          <span className="truncate">{triggerCaption}</span>
          <ChevronDown className="size-3.5 shrink-0" aria-hidden="true" />
        </button>
      )}
    >
      <div className="library-bot-filter-row">
        <button
          type="button"
          className={cn("library-bot-filter-option", selectedBotId === "" && "is-selected")}
          onClick={() => choose("")}
        >
          <span className="library-bot-filter-check" aria-hidden="true">
            {selectedBotId === "" && <Check className="size-3.5" />}
          </span>
          <span className="truncate">{t("libraryAllBots")}</span>
        </button>
        {hiddenIds.length > 0 && (
          <button type="button" className="library-bot-show-all" onClick={onRevealAll}>
            {t("libraryShowAllBots")}
          </button>
        )}
      </div>

      {bots.length > 0 ? <div role="separator" className="library-bot-filter-divider" /> : null}

      <div className="library-bot-filter-list">
        {bots.map((entry) => {
          const active = selectedBotId === entry.id;
          const hidden = hiddenLookup.has(entry.id);
          const visibilityActionLabel = hidden
            ? `${t("libraryShowBotAttachmentsPrefix")}${entry.name}${t("libraryShowBotAttachmentsSuffix")}`
            : `${t("libraryHideBotAttachmentsPrefix")}${entry.name}${t("libraryHideBotAttachmentsSuffix")}`;

          return (
            <div key={entry.id} className={cn("library-bot-filter-row", hidden && "is-hidden")}>
              <button
                type="button"
                className={cn("library-bot-filter-option", active && "is-selected")}
                onClick={() => choose(entry.id)}
              >
                <span className="library-bot-filter-check" aria-hidden="true">
                  {active && <Check className="size-3.5" />}
                </span>
                <span className="truncate">{entry.name}</span>
              </button>
              <button
                type="button"
                className={cn("library-bot-hide-toggle", hidden && "is-hidden")}
                aria-pressed={hidden}
                aria-label={visibilityActionLabel}
                title={visibilityActionLabel}
                onClick={(ev) => {
                  ev.stopPropagation();
                  onToggleHide(entry.id);
                }}
              >
                {hidden ? (
                  <EyeOff className="size-3.5" aria-hidden="true" />
                ) : (
                  <Eye className="size-3.5" aria-hidden="true" />
                )}
              </button>
            </div>
          );
        })}
      </div>
    </LibraryPopover>
  );
}

export function LibraryToolbar({
  t,
  scope,
  query,
  facets,
  selectedTags,
  bots,
  botId,
  hiddenBotIds,
  sort,
  viewMode,
  onQueryChange,
  onTagToggle,
  onClearFilters,
  onBotChange,
  onToggleHiddenBot,
  onShowAllBots,
  onSortChange,
  onViewModeChange,
}: LibraryToolbarProps) {
  const [tagFilterInput, setTagFilterInput] = useState("");

  const { inlineFacets, overflowFacets } = useMemo(() => {
    const selectedSet = new Set(selectedTags);
    const facetByKey = new Map(facets.map((f) => [f.key, f]));

    const pinned: LibraryTagFacetView[] = selectedTags.map(
      (tagKey) =>
        facetByKey.get(tagKey) ?? {
          key: tagKey,
          kind: tagKey.startsWith("sys:") ? "system" : "custom",
          count: 0,
        },
    );

    const remaining = facets.filter((f) => f.count > 0 && !selectedSet.has(f.key));
    const slotsLeft = Math.max(0, MAX_VISIBLE_TAG_PILLS - pinned.length);
    const inline = [...pinned, ...remaining.slice(0, slotsLeft)];
    const inlineKeys = new Set(inline.map((f) => f.key));
    const overflow = facets.filter((f) => f.count > 0 && !inlineKeys.has(f.key));

    return { inlineFacets: inline, overflowFacets: overflow };
  }, [facets, selectedTags]);

  const normalizedTagQuery = tagFilterInput.toLocaleLowerCase();

  return (
    <header className="library-toolbar">
      <div className="library-toolbar-main">
        <div className="library-toolbar-title">
          <h2>{resolveScopeHeading(scope, t)}</h2>
          <span className="library-toolbar-count">{t("libraryDocTitle")}</span>
        </div>
        <label className="library-search">
          <Search className="size-4 shrink-0" aria-hidden="true" />
          <span className="sr-only">{t("librarySearchMaterials")}</span>
          <input
            value={query}
            placeholder={t("librarySearchMaterials")}
            onChange={(ev) => onQueryChange(ev.target.value)}
          />
        </label>
      </div>

      <div className="library-filter-row">
        <button
          type="button"
          className={cn("library-tag-pill", selectedTags.length === 0 && "is-selected")}
          aria-pressed={selectedTags.length === 0}
          onClick={onClearFilters}
        >
          {t("libraryTagAny")}
        </button>

        {inlineFacets.map((item) => {
          const picked = selectedTags.includes(item.key);
          return (
            <button
              key={item.key}
              type="button"
              className={cn("library-tag-pill", picked && "is-selected")}
              aria-pressed={picked}
              onClick={() => onTagToggle(item.key)}
            >
              {libraryTagLabel(item.key, t)}
              <span>{item.count}</span>
            </button>
          );
        })}

        {overflowFacets.length > 0 && (
          <LibraryPopover
            align="start"
            className="library-more-tags"
            trigger={({ toggle }) => (
              <button type="button" className="library-filter-more" onClick={toggle}>
                {t("libraryMoreTags")}
                <ChevronDown className="size-3.5" aria-hidden="true" />
              </button>
            )}
          >
            <input
              value={tagFilterInput}
              placeholder={t("librarySearchTags")}
              onChange={(ev) => setTagFilterInput(ev.target.value)}
            />
            {overflowFacets
              .filter((item) =>
                libraryTagLabel(item.key, t).toLocaleLowerCase().includes(normalizedTagQuery),
              )
              .map((item) => (
                <button
                  key={item.key}
                  type="button"
                  className="library-more-tag-item"
                  onClick={() => onTagToggle(item.key)}
                >
                  {selectedTags.includes(item.key) && <Check className="size-3.5" />}
                  <span>{libraryTagLabel(item.key, t)}</span>
                  <span>{item.count}</span>
                </button>
              ))}
          </LibraryPopover>
        )}

        <span className="library-filter-spacer" />

        <BotFilterMenu
          t={t}
          bots={bots}
          selectedBotId={botId}
          hiddenIds={hiddenBotIds}
          onPickBot={onBotChange}
          onToggleHide={onToggleHiddenBot}
          onRevealAll={onShowAllBots}
        />

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              className="library-sort-trigger"
              aria-label={t("librarySortBy")}
              title={`${t("librarySortBy")} · ${resolveSortCaption(sort, t)}`}
            >
              <ArrowDownWideNarrow className="size-4" aria-hidden="true" />
              <span className="sr-only">{resolveSortCaption(sort, t)}</span>
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent className="min-w-44" align="end" collisionPadding={12}>
            <DropdownMenuLabel>{t("librarySortBy")}</DropdownMenuLabel>
            <DropdownMenuRadioGroup
              value={sort}
              onValueChange={(next) => onSortChange(next as LibrarySort)}
            >
              {LIBRARY_SORTS.map((option) => (
                <DropdownMenuRadioItem key={option} value={option}>
                  {resolveSortCaption(option, t)}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </DropdownMenuContent>
        </DropdownMenu>

        <div className="library-view-toggle" role="group" aria-label={t("libraryViewModeAria")}>
          <button
            type="button"
            aria-label={t("libraryListView")}
            aria-pressed={viewMode === "list"}
            onClick={() => onViewModeChange("list")}
          >
            <List className="size-4" aria-hidden="true" />
          </button>
          <button
            type="button"
            aria-label={t("libraryGridView")}
            aria-pressed={viewMode === "grid"}
            onClick={() => onViewModeChange("grid")}
          >
            <Grid2X2 className="size-4" aria-hidden="true" />
          </button>
        </div>
      </div>
    </header>
  );
}
