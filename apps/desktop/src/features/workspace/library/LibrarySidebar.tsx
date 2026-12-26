import {
  Archive,
  ArchiveRestore,
  FileText,
  FolderOpen,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Send,
  Trash2,
} from "lucide-react";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import { cn } from "../../../lib/cn";
import type { LibraryEntryView, LibraryScope, LibraryScopeCounts } from "../../../lib/types";
import { LibraryFileIcon } from "./LibraryFileIcon";

const RECENT_COLLAPSED_CAP = 5;

export interface LibrarySidebarProps {
  api: WorkspaceApi | null;
  t: (key: AppMessageKey) => string;
  scope: LibraryScope;
  scopeCounts: LibraryScopeCounts | null;
  recentItems: readonly LibraryEntryView[];
  recentExpanded: boolean;
  collapsed: boolean;
  disabled?: boolean;
  onNewNote: () => void;
  onScopeChange: (scope: LibraryScope) => void;
  onRecentExpandedChange: (expanded: boolean) => void;
  onOpenRecent: (entry: LibraryEntryView) => void;
  onToggle: () => void;
}

interface ScopeNavEntry {
  id: LibraryScope;
  labelKey: AppMessageKey;
  Icon: typeof FolderOpen;
}

const BASE_SCOPE_ENTRIES: readonly ScopeNavEntry[] = [
  { id: "all", labelKey: "libraryScopeAll", Icon: FolderOpen },
  { id: "notes", labelKey: "libraryScopeNotes", Icon: FileText },
  { id: "user_sent", labelKey: "libraryScopeUserSent", Icon: Send },
  { id: "bot_sent", labelKey: "libraryScopeBotSent", Icon: Archive },
];

function getScopeCount(
  counts: LibraryScopeCounts | null,
  scope: LibraryScope,
): number | undefined {
  if (!counts) return undefined;
  const table: Record<LibraryScope, number> = {
    all: counts.all,
    notes: counts.notes,
    user_sent: counts.userSent,
    bot_sent: counts.botSent,
    archived: counts.archived,
    trash: counts.trash,
  };
  return table[scope];
}

export function LibrarySidebar({
  api,
  t,
  scope,
  scopeCounts,
  recentItems,
  recentExpanded,
  collapsed,
  disabled = false,
  onNewNote,
  onScopeChange,
  onRecentExpandedChange,
  onOpenRecent,
  onToggle,
}: LibrarySidebarProps) {
  const showArchivedScope = (scopeCounts?.archived ?? 0) > 0 || scope === "archived";
  const navEntries: ScopeNavEntry[] = showArchivedScope
    ? [...BASE_SCOPE_ENTRIES, { id: "archived", labelKey: "libraryScopeArchived", Icon: ArchiveRestore }]
    : [...BASE_SCOPE_ENTRIES];

  const displayedRecents = recentExpanded
    ? recentItems
    : recentItems.slice(0, RECENT_COLLAPSED_CAP);
  const collapseActionLabel = collapsed
    ? t("libraryExpandSidebar")
    : t("libraryCollapseSidebar");

  return (
    <aside
      className={cn("library-sidebar", collapsed && "is-collapsed")}
      aria-label={t("libraryNavAria")}
    >
      <button
        type="button"
        className="library-new-note-button"
        aria-label={t("libraryNewNoteBtn")}
        title={collapsed ? t("libraryNewNoteBtn") : undefined}
        disabled={disabled}
        onClick={onNewNote}
      >
        <Plus className="size-4" aria-hidden="true" />
        {!collapsed && <span>{t("libraryNewNoteBtn")}</span>}
      </button>

      <nav className="library-scope-list" aria-label={t("libraryCategoriesAria")}>
        {navEntries.map(({ id, labelKey, Icon }) => {
          const text = t(labelKey);
          return (
            <button
              key={id}
              type="button"
              className="library-scope-item"
              aria-current={scope === id ? "page" : undefined}
              title={collapsed ? text : undefined}
              onClick={() => onScopeChange(id)}
            >
              <Icon className="size-4 shrink-0" strokeWidth={1.7} />
              {!collapsed && <span className="truncate">{text}</span>}
              {!collapsed && (
                <span className="library-scope-count">{getScopeCount(scopeCounts, id)}</span>
              )}
            </button>
          );
        })}
      </nav>

      {!collapsed && (
        <section className="library-recent-section" aria-label={t("libraryRecentHeading")}>
          <div className="library-section-heading">
            <span>{t("libraryRecentHeading")}</span>
            {recentItems.length > RECENT_COLLAPSED_CAP && (
              <button
                type="button"
                onClick={() => onRecentExpandedChange(!recentExpanded)}
              >
                {recentExpanded ? t("libraryCollapse") : t("libraryExpand")}
              </button>
            )}
          </div>
          {displayedRecents.length === 0 ? (
            <p className="library-sidebar-empty">{t("libraryRecentEmpty")}</p>
          ) : (
            <div className="library-recent-list">
              {displayedRecents.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  className="library-recent-item"
                  onClick={() => onOpenRecent(item)}
                >
                  <LibraryFileIcon api={api} entry={item} size="sm" />
                  <span className="truncate">{item.title}</span>
                </button>
              ))}
            </div>
          )}
        </section>
      )}

      <div className="library-sidebar-footer">
        <button
          type="button"
          className="library-sidebar-toggle"
          onClick={onToggle}
          aria-expanded={!collapsed}
          aria-label={collapseActionLabel}
          title={collapseActionLabel}
        >
          {collapsed ? (
            <PanelLeftOpen className="size-4 shrink-0" strokeWidth={1.7} aria-hidden="true" />
          ) : (
            <PanelLeftClose className="size-4 shrink-0" strokeWidth={1.7} aria-hidden="true" />
          )}
          {!collapsed && <span>{t("libraryCollapse")}</span>}
        </button>
        <button
          type="button"
          className={cn("library-trash-item", scope === "trash" && "is-selected")}
          aria-current={scope === "trash" ? "page" : undefined}
          title={collapsed ? t("libraryScopeTrash") : undefined}
          onClick={() => onScopeChange("trash")}
        >
          <Trash2 className="size-4 shrink-0" strokeWidth={1.7} />
          {!collapsed && <span>{t("libraryScopeTrash")}</span>}
          {!collapsed && (scopeCounts?.trash ?? 0) > 0 && (
            <span className="library-scope-count">{scopeCounts?.trash}</span>
          )}
        </button>
      </div>
    </aside>
  );
}
