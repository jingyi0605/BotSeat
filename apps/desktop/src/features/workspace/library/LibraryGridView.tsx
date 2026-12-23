import { LibraryFileIcon } from "./LibraryFileIcon";
import {
  LibraryEntryControls,
  LibraryEntryHeading,
  type LibraryEntryViewProps,
} from "./LibraryListView";

export function LibraryGridView({
  api,
  t,
  locale,
  entries,
  bots,
  account,
  disabled,
  canForward,
  onOpen,
  onAction,
  onOpenOutcome,
  onOpenEntry,
}: LibraryEntryViewProps) {
  return (
    <div className="library-grid-view" role="list">
      {entries.map((entry) => (
        <div key={entry.id} className="library-grid-card" role="listitem">
          <button
            type="button"
            className="library-grid-open"
            onClick={() => onOpen(entry)}
          >
            <LibraryFileIcon api={api} entry={entry} size="lg" />
            <LibraryEntryHeading t={t} locale={locale} entry={entry} />
          </button>
          <LibraryEntryControls
            api={api}
            t={t}
            entry={entry}
            bots={bots}
            account={account}
            disabled={disabled}
            canForward={canForward}
            onAction={onAction}
            onOpenOutcome={onOpenOutcome}
            onOpenEntry={onOpenEntry}
          />
        </div>
      ))}
    </div>
  );
}
