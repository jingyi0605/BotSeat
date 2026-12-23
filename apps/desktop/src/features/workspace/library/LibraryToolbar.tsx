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
import {
  LIBRARY_SORTS,
  type LibraryEntryBotView,
  type LibraryScope,
  type LibrarySort,
  type LibraryTagFacetView,
} from "../../../lib/types";
import { libraryTagLabel } from "./library-helpers";
import { LibraryPopover } from "./LibraryPopover";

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
  onQueryChange: (value: string) => void;
  onTagToggle: (tag: string) => void;
  onClearFilters: () => void;
  onBotChange: (botId: string) => void;
  onToggleHiddenBot: (botId: string) => void;
  onShowAllBots: () => void;
  onSortChange: (sort: LibrarySort) => void;
  onViewModeChange: (mode: "list" | "grid") => void;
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
  const [tagQuery, setTagQuery] = useState("");
  const [botMenuOpen, setBotMenuOpen] = useState(false);

  const hiddenSet = useMemo(() => new Set(hiddenBotIds), [hiddenBotIds]);
  const hiddenCount = hiddenBotIds.length;
  const activeBot = useMemo(() => bots.find((bot) => bot.id === botId), [bots, botId]);
  const botFilterLabel = activeBot ? activeBot.name : t("libraryAllBots");

  const scopeLabels: Record<LibraryScope, string> = {
    all: t("libraryScopeAll"),
    notes: t("libraryScopeNotes"),
    user_sent: t("libraryScopeUserSent"),
    bot_sent: t("libraryScopeBotSent"),
    archived: t("libraryScopeArchived"),
    trash: t("libraryScopeTrash"),
  };

  const sortLabels: Record<LibrarySort, string> = {
    recent: t("librarySortRecent"),
    created: t("librarySortCreated"),
    opened: t("librarySortOpened"),
  };

  const visibleFacets = useMemo(() => {
    const selected: LibraryTagFacetView[] = selectedTags.map(
      (key) =>
        facets.find((facet) => facet.key === key) ?? {
          key,
          kind: key.startsWith("sys:") ? "system" : "custom",
          count: 0,
        },
    );
    const available = facets.filter(
      (facet) => !selectedTags.includes(facet.key) && facet.count > 0,
    );
    return [...selected, ...available.slice(0, Math.max(0, 8 - selected.length))];
  }, [facets, selectedTags]);

  const hiddenFacets = facets.filter(
    (facet) =>
      facet.count > 0 && !visibleFacets.some((visible) => visible.key === facet.key),
  );

  return (
    <header className="library-toolbar">
      <div className="library-toolbar-main">
        <div className="library-toolbar-title">
          <h2>{scopeLabels[scope]}</h2>
          <span className="library-toolbar-count">{t("libraryDocTitle")}</span>
        </div>
        <label className="library-search">
          <Search className="size-4 shrink-0" aria-hidden="true" />
          <span className="sr-only">{t("librarySearchMaterials")}</span>
          <input
            value={query}
            onChange={(event) => onQueryChange(event.target.value)}
            placeholder={t("librarySearchMaterials")}
          />
        </label>
      </div>

      <div className="library-filter-row">
        <button
          type="button"
          className={`library-tag-pill ${selectedTags.length === 0 ? "is-selected" : ""}`}
          aria-pressed={selectedTags.length === 0}
          onClick={onClearFilters}
        >
          {t("libraryTagAny")}
        </button>

        {visibleFacets.map((facet) => (
          <button
            key={facet.key}
            type="button"
            className={`library-tag-pill ${selectedTags.includes(facet.key) ? "is-selected" : ""}`}
            aria-pressed={selectedTags.includes(facet.key)}
            onClick={() => onTagToggle(facet.key)}
          >
            {libraryTagLabel(facet.key, t)}
            <span>{facet.count}</span>
          </button>
        ))}

        {hiddenFacets.length > 0 && (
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
              value={tagQuery}
              onChange={(event) => setTagQuery(event.target.value)}
              placeholder={t("librarySearchTags")}
            />
            {hiddenFacets
              .filter((facet) =>
                libraryTagLabel(facet.key, t)
                  .toLocaleLowerCase()
                  .includes(tagQuery.toLocaleLowerCase()),
              )
              .map((facet) => (
                <button
                  key={facet.key}
                  type="button"
                  className="library-more-tag-item"
                  onClick={() => onTagToggle(facet.key)}
                >
                  {selectedTags.includes(facet.key) && <Check className="size-3.5" />}
                  <span>{libraryTagLabel(facet.key, t)}</span>
                  <span>{facet.count}</span>
                </button>
              ))}
          </LibraryPopover>
        )}

        <span className="library-filter-spacer" />

        <LibraryPopover
          open={botMenuOpen}
          onOpenChange={setBotMenuOpen}
          align="end"
          className="library-bot-filter-popover"
          trigger={({ toggle }) => (
            <button
              type="button"
              aria-label={t("libraryBotFilterAria")}
              aria-expanded={botMenuOpen}
              className={`library-bot-filter-trigger ${botId ? "is-active" : ""}`}
              onClick={toggle}
            >
              <span className="truncate">{botFilterLabel}</span>
              <ChevronDown className="size-3.5 shrink-0" aria-hidden="true" />
            </button>
          )}
        >
          <div className="library-bot-filter-row">
            <button
              type="button"
              className={`library-bot-filter-option ${botId === "" ? "is-selected" : ""}`}
              onClick={() => {
                onBotChange("");
                setBotMenuOpen(false);
              }}
            >
              <span className="library-bot-filter-check" aria-hidden="true">
                {botId === "" && <Check className="size-3.5" />}
              </span>
              <span className="truncate">{t("libraryAllBots")}</span>
            </button>
            {hiddenCount > 0 && (
              <button
                type="button"
                className="library-bot-show-all"
                onClick={onShowAllBots}
              >
                {t("libraryShowAllBots")}
              </button>
            )}
          </div>
          {bots.length > 0 && <div className="library-bot-filter-divider" role="separator" />}
          <div className="library-bot-filter-list">
            {bots.map((bot) => {
              const isSelected = botId === bot.id;
              const isHidden = hiddenSet.has(bot.id);
              const toggleLabel = isHidden
                ? `${t("libraryShowBotAttachmentsPrefix")}${bot.name}${t("libraryShowBotAttachmentsSuffix")}`
                : `${t("libraryHideBotAttachmentsPrefix")}${bot.name}${t("libraryHideBotAttachmentsSuffix")}`;
              return (
                <div
                  key={bot.id}
                  className={`library-bot-filter-row ${isHidden ? "is-hidden" : ""}`}
                >
                  <button
                    type="button"
                    className={`library-bot-filter-option ${isSelected ? "is-selected" : ""}`}
                    onClick={() => {
                      onBotChange(bot.id);
                      setBotMenuOpen(false);
                    }}
                  >
                    <span className="library-bot-filter-check" aria-hidden="true">
                      {isSelected && <Check className="size-3.5" />}
                    </span>
                    <span className="truncate">{bot.name}</span>
                  </button>
                  <button
                    type="button"
                    className={`library-bot-hide-toggle ${isHidden ? "is-hidden" : ""}`}
                    aria-pressed={isHidden}
                    aria-label={toggleLabel}
                    title={toggleLabel}
                    onClick={(event) => {
                      event.stopPropagation();
                      onToggleHiddenBot(bot.id);
                    }}
                  >
                    {isHidden ? (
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

        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              aria-label={t("librarySortBy")}
              title={`${t("librarySortBy")} · ${sortLabels[sort]}`}
              className="library-sort-trigger"
            >
              <ArrowDownWideNarrow className="size-4" aria-hidden="true" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" collisionPadding={12} className="min-w-44">
            <DropdownMenuLabel>{t("librarySortBy")}</DropdownMenuLabel>
            <DropdownMenuRadioGroup
              value={sort}
              onValueChange={(value) => onSortChange(value as LibrarySort)}
            >
              {LIBRARY_SORTS.map((value) => (
                <DropdownMenuRadioItem key={value} value={value}>
                  {sortLabels[value]}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
          </DropdownMenuContent>
        </DropdownMenu>

        <div
          className="library-view-toggle"
          role="group"
          aria-label={t("libraryViewModeAria")}
        >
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
