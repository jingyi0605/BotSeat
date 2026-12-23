import { Pin } from "lucide-react";
import { BotAvatar } from "../../../components/brand/BotAvatar";
import { formatAttachmentSize } from "../../../components/ui/FileGlyph";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { Locale } from "../../../lib/theme";
import type { BotSummary, LibraryEntryView } from "../../../lib/types";
import {
  formatPurgeCountdownLabel,
  libraryRelativeAge,
} from "./library-helpers";
import { LibraryEntryActions, type LibraryAction } from "./LibraryEntryActions";
import { LibraryFileIcon } from "./LibraryFileIcon";
import { LibraryNoteIndexPopover } from "./LibraryNoteIndexPopover";

export interface LibraryEntryViewProps {
  api: WorkspaceApi | null;
  t: (key: AppMessageKey) => string;
  locale: Locale;
  entries: readonly LibraryEntryView[];
  bots: readonly BotSummary[];
  account: { name: string; initials: string };
  disabled?: boolean;
  canForward?: boolean;
  onOpen: (entry: LibraryEntryView) => void;
  onAction?: (entry: LibraryEntryView, action: LibraryAction) => void;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenEntry?: (entry: LibraryEntryView) => void;
}

export function LibraryEntryHeading({
  t,
  locale,
  entry,
}: {
  t: (key: AppMessageKey) => string;
  locale: Locale;
  entry: LibraryEntryView;
}) {
  const { tags } = entry;
  const archived = Boolean(entry.archivedAt) && !entry.trashedAt;
  const purgeLabel = archived
    ? formatPurgeCountdownLabel(entry.archivePurgeAt, t)
    : entry.trashedAt
      ? formatPurgeCountdownLabel(entry.trashPurgeAt, t)
      : null;
  const ageLabel = libraryRelativeAge(entry.updatedAt, Date.now(), locale, t("libraryJustNow"));
  const sizeText =
    entry.file && entry.file.byteSize > 0 ? formatAttachmentSize(entry.file.byteSize) : "";

  return (
    <span className="library-entry-heading">
      <strong className="truncate" title={entry.title}>
        {entry.title}
      </strong>
      <span className="library-entry-metadata">
        <span className="library-file-details">
          <time dateTime={entry.updatedAt}>{ageLabel}</time>
          {sizeText && (
            <>
              <span aria-hidden="true">·</span>
              <span>{sizeText}</span>
            </>
          )}
        </span>
        {entry.pinnedAt && !entry.trashedAt && !archived && (
          <Pin className="size-3.5 shrink-0" aria-label={t("libraryPinnedBadge")} />
        )}
        {archived && (
          <span className="library-status-pill is-archived">{t("libraryArchivedBadge")}</span>
        )}
        {purgeLabel && <span className="library-status-pill">{purgeLabel}</span>}
        {tags.slice(0, 2).map((tag) => (
          <span className="library-list-tag" key={tag} title={`#${tag}`}>
            #{tag}
          </span>
        ))}
        {tags.length > 2 && (
          <span
            className="library-list-tag"
            title={tags
              .slice(2)
              .map((tag) => `#${tag}`)
              .join(" · ")}
          >
            +{tags.length - 2}
          </span>
        )}
      </span>
    </span>
  );
}

export function LibraryEntryControls({
  api,
  t,
  entry,
  bots,
  account,
  disabled,
  canForward,
  onAction,
  onOpenOutcome,
  onOpenEntry,
}: {
  entry: LibraryEntryView;
} & Omit<LibraryEntryViewProps, "entries" | "onOpen" | "locale">) {
  const botId = entry.origin === "bot" ? (entry.bot?.id ?? entry.botId) : null;
  const snapshot = botId ? bots.find((candidate) => candidate.id === botId) : undefined;
  const bot = entry.origin === "bot" ? (entry.bot ?? (snapshot ? {
    id: snapshot.id,
    name: snapshot.name,
    avatarColor: snapshot.color,
    icon: snapshot.icon,
    avatarUrl: snapshot.avatarUrl,
    hasAvatar: Boolean(snapshot.avatarUrl),
    updatedAt: snapshot.updatedAt,
  } : null)) : null;

  const owner =
    entry.origin === "user"
      ? account.name
      : (snapshot?.name ?? bot?.name ?? t("libraryBotFallbackName"));
  const initials = entry.origin === "user" ? account.initials : owner.slice(0, 1).toUpperCase();

  return (
    <div className="library-entry-controls">
      <LibraryNoteIndexPopover
        api={api}
        t={t}
        entry={entry}
        onOpenOutcome={onOpenOutcome}
        onOpenEntry={onOpenEntry}
        onDownload={onAction ? (item) => onAction(item, "download") : undefined}
      />
      <span className="library-owner" title={owner}>
        <span className="truncate">{owner}</span>
        <span className="library-owner-avatar" aria-hidden="true">
          {bot ? (
            <BotAvatar
              icon={snapshot?.icon ?? bot.icon}
              color={snapshot?.color ?? bot.avatarColor}
              avatarUrl={snapshot?.avatarUrl ?? bot.avatarUrl}
              fallbackName={owner}
              size={22}
            />
          ) : (
            <span className="library-user-avatar">{initials}</span>
          )}
        </span>
      </span>
      {onAction && (
        <LibraryEntryActions
          t={t}
          entry={entry}
          disabled={disabled}
          canForward={canForward}
          onAction={onAction}
          onOpenOutcome={onOpenOutcome}
        />
      )}
    </div>
  );
}

export function LibraryListView({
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
    <div className="library-list-view" role="list">
      {entries.map((entry) => (
        <div key={entry.id} className="library-list-row" role="listitem">
          <button
            type="button"
            className="library-list-open"
            onClick={() => onOpen(entry)}
          >
            <LibraryFileIcon api={api} entry={entry} />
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
