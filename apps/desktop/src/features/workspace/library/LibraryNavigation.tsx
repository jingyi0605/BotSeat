import { ChevronDown, History, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { Button } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { LibraryEntryView, LibraryScope, LibraryScopeCounts } from "../../../lib/types";
import { LibraryFileIcon } from "./LibraryFileIcon";
import { readLibraryPreference, writeLibraryPreference } from "./library-helpers";

interface LibraryNavigationProps {
  api: WorkspaceApi | null;
  t: (key: AppMessageKey) => string;
  scope: LibraryScope;
  scopeCounts: LibraryScopeCounts | null;
  recentItems: readonly LibraryEntryView[];
  disabled: boolean;
  canEmptyTrash?: boolean;
  emptyingTrash?: boolean;
  onEmptyTrash?: () => void;
  onNewNote: () => void;
  onScopeChange: (scope: LibraryScope) => void;
  onOpenRecent: (entry: LibraryEntryView) => void;
}

const scopes: readonly [LibraryScope, AppMessageKey, keyof LibraryScopeCounts][] = [
  ["all", "libraryScopeAll", "all"],
  ["notes", "libraryScopeNotes", "notes"],
  ["user_sent", "libraryScopeUserSent", "userSent"],
  ["bot_sent", "libraryScopeBotSent", "botSent"],
  ["archived", "libraryScopeArchived", "archived"],
  ["trash", "libraryScopeTrash", "trash"],
];

// Keep the visibility preference from the former sidebar.
const recentPreference = "botseat.library.sidebarCollapsed";

export function LibraryNavigation({
  api,
  t,
  scope,
  scopeCounts,
  recentItems,
  disabled,
  canEmptyTrash = false,
  emptyingTrash = false,
  onEmptyTrash,
  onNewNote,
  onScopeChange,
  onOpenRecent,
}: LibraryNavigationProps) {
  const [showRecent, setShowRecent] = useState(
    () => readLibraryPreference(recentPreference, "1") === "0",
  );

  return (
    <header aria-label={t("libraryNavAria")}>
      <div className="go-subbar">
        <nav className="go-subnav" aria-label={t("libraryCategoriesAria")}>
          {scopes.map(([id, label, key]) => {
            const count = scopeCounts?.[key];
            if (id === "archived" && !count && scope !== id) return null;
            return (
              <button
                type="button"
                key={id}
                aria-pressed={scope === id}
                onClick={() => onScopeChange(id)}
              >
                {t(label)}
                {count !== undefined && (id !== "trash" || count > 0) && (
                  <span className="go-subnav-count" aria-hidden>{count}</span>
                )}
              </button>
            );
          })}
        </nav>
        <div className="library-actions">
          {scope === "trash" && onEmptyTrash && (
            <Button
              variant="danger"
              size="sm"
              leftIcon={<Trash2 size={14} aria-hidden />}
              loading={emptyingTrash}
              disabled={disabled || !canEmptyTrash}
              onClick={onEmptyTrash}
            >
              {t("libraryEmptyTrashBtn")}
            </Button>
          )}
          <button
            type="button"
            className="go-link"
            aria-expanded={showRecent}
            onClick={() => {
              setShowRecent(!showRecent);
              writeLibraryPreference(recentPreference, showRecent ? "1" : "0");
            }}
          >
            <History size={15} aria-hidden />
            {t("libraryRecentHeading")}
            <ChevronDown size={13} aria-hidden />
          </button>
          <button
            type="button"
            className="library-new-note-button"
            disabled={disabled}
            onClick={onNewNote}
          >
            <Plus size={15} aria-hidden />
            {t("libraryNewNoteBtn")}
          </button>
        </div>
      </div>
      {showRecent && (
        <section className="library-recent-list" aria-label={t("libraryRecentHeading")}>
          {recentItems.length === 0 && <p>{t("libraryRecentEmpty")}</p>}
          {recentItems.map((item) => (
            <button
              key={item.id}
              type="button"
              title={item.title}
              onClick={() => onOpenRecent(item)}
            >
              <LibraryFileIcon api={api} entry={item} size="sm" />
              <span className="truncate">{item.title}</span>
            </button>
          ))}
        </section>
      )}
    </header>
  );
}
