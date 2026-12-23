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
import type { LibraryEntryView, LibraryScope, LibraryScopeCounts } from "../../../lib/types";
import { LibraryFileIcon } from "./LibraryFileIcon";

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

function countForScope(counts: LibraryScopeCounts | null, scope: LibraryScope): number | undefined {
  if (!counts) return undefined;
  switch (scope) {
    case "all":
      return counts.all;
    case "notes":
      return counts.notes;
    case "user_sent":
      return counts.userSent;
    case "bot_sent":
      return counts.botSent;
    case "archived":
      return counts.archived;
    case "trash":
      return counts.trash;
  }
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
  const scopes: Array<{ id: LibraryScope; label: string; icon: typeof FolderOpen }> = [
    { id: "all", label: t("libraryScopeAll"), icon: FolderOpen },
    { id: "notes", label: t("libraryScopeNotes"), icon: FileText },
    { id: "user_sent", label: t("libraryScopeUserSent"), icon: Send },
    { id: "bot_sent", label: t("libraryScopeBotSent"), icon: Archive },
  ];
  if ((scopeCounts?.archived ?? 0) > 0 || scope === "archived") {
    scopes.push({ id: "archived", label: t("libraryScopeArchived"), icon: ArchiveRestore });
  }

  const visibleRecent = recentExpanded ? recentItems : recentItems.slice(0, 5);
  const ToggleIcon = collapsed ? PanelLeftOpen : PanelLeftClose;
  const toggleLabel = collapsed ? t("libraryExpandSidebar") : t("libraryCollapseSidebar");

  return (
    <aside
      className={`library-sidebar ${collapsed ? "is-collapsed" : ""}`}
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
        {scopes.map(({ id, label, icon: Icon }) => (
          <button
            key={id}
            type="button"
            className="library-scope-item"
            aria-current={scope === id ? "page" : undefined}
            title={collapsed ? label : undefined}
            onClick={() => onScopeChange(id)}
          >
            <Icon className="size-4 shrink-0" strokeWidth={1.7} />
            {!collapsed && <span className="truncate">{label}</span>}
            {!collapsed && (
              <span className="library-scope-count">{countForScope(scopeCounts, id)}</span>
            )}
          </button>
        ))}
      </nav>

      {!collapsed && (
        <section className="library-recent-section" aria-label={t("libraryRecentHeading")}>
          <div className="library-section-heading">
            <span>{t("libraryRecentHeading")}</span>
            {recentItems.length > 5 && (
              <button
                type="button"
                onClick={() => onRecentExpandedChange(!recentExpanded)}
              >
                {recentExpanded ? t("libraryCollapse") : t("libraryExpand")}
              </button>
            )}
          </div>
          {visibleRecent.length === 0 ? (
            <p className="library-sidebar-empty">{t("libraryRecentEmpty")}</p>
          ) : (
            <div className="library-recent-list">
              {visibleRecent.map((entry) => (
                <button
                  key={entry.id}
                  type="button"
                  className="library-recent-item"
                  onClick={() => onOpenRecent(entry)}
                >
                  <LibraryFileIcon api={api} entry={entry} size="sm" />
                  <span className="truncate">{entry.title}</span>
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
          aria-label={toggleLabel}
          title={toggleLabel}
        >
          <ToggleIcon className="size-4 shrink-0" strokeWidth={1.7} aria-hidden="true" />
          {!collapsed && <span>{t("libraryCollapse")}</span>}
        </button>
        <button
          type="button"
          className={`library-trash-item ${scope === "trash" ? "is-selected" : ""}`}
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
