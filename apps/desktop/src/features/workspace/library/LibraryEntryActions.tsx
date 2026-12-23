import { MoreHorizontal } from "lucide-react";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { LibraryEntryView } from "../../../lib/types";
import { isLibraryArchive } from "./library-helpers";

export type LibraryAction =
  | "preview"
  | "download"
  | "pin"
  | "trash"
  | "restore"
  | "delete"
  | "tags"
  | "go"
  | "link"
  | "source"
  | "forward";

export function LibraryEntryActions({
  t,
  entry,
  disabled = false,
  canForward = false,
  onAction,
  onOpenOutcome,
}: {
  t: (key: AppMessageKey) => string;
  entry: LibraryEntryView;
  disabled?: boolean;
  canForward?: boolean;
  onAction: (entry: LibraryEntryView, action: LibraryAction) => void;
  onOpenOutcome?: (outcomeId: string) => void;
}) {
  const isArchived = Boolean(entry.archivedAt) && !entry.trashedAt;
  const canDownload = Boolean(entry.assetSha256 || entry.assetRef || entry.outputFileUrl);

  const outcomes = [
    ...new Map(
      entry.linkedOutcomes
        .filter((link) => link.relation !== "self" && link.relation !== "parent_note")
        .map((link) => [link.id, link]),
    ).values(),
  ];
  const sourceNotes = [
    ...new Map(
      entry.linkedOutcomes
        .filter((link) => link.relation === "parent_note")
        .map((link) => [link.id, link]),
    ).values(),
  ];

  const linkedItems = (links: typeof outcomes, label: string) => {
    if (entry.kind !== "file" || !onOpenOutcome || links.length === 0) return null;
    const [first] = links;
    if (links.length === 1 && first) {
      return (
        <DropdownMenuItem onSelect={() => onOpenOutcome(first.id)}>{label}</DropdownMenuItem>
      );
    }
    return (
      <DropdownMenuSub>
        <DropdownMenuSubTrigger>{label}</DropdownMenuSubTrigger>
        <DropdownMenuSubContent>
          {links.map((link) => (
            <DropdownMenuItem key={link.id} onSelect={() => onOpenOutcome(link.id)}>
              {link.title}
            </DropdownMenuItem>
          ))}
        </DropdownMenuSubContent>
      </DropdownMenuSub>
    );
  };

  const item = (
    action: LibraryAction,
    label: string,
    opts?: { danger?: boolean; disabled?: boolean },
  ) => (
    <DropdownMenuItem
      danger={opts?.danger}
      disabled={opts?.disabled}
      onSelect={() => onAction(entry, action)}
    >
      {label}
    </DropdownMenuItem>
  );

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className="library-row-menu"
          aria-label={t("libraryMoreActions")}
        >
          <MoreHorizontal className="size-4" aria-hidden="true" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        {isArchived ? (
          <>
            {canDownload && item("download", t("libraryDownloadLocalBtn"))}
            {canForward && item("forward", t("libraryForwardBtn"), { disabled })}
          </>
        ) : (
          <>
            {entry.kind === "note" && item("preview", t("libraryOpenMaterial"))}
            {canDownload &&
              !isLibraryArchive(entry) &&
              item("preview", t("libraryPreviewMaterial"))}
            {canDownload && item("download", t("libraryDownloadFile"))}
            {entry.channelAvailable &&
              entry.channelId &&
              item("source", t("libraryOpenSourceConversation"))}
            {linkedItems(outcomes, t("libraryViewLinkedOutcomes"))}
            {linkedItems(sourceNotes, t("libraryViewSourceNote"))}
            {entry.trashedAt ? (
              <>
                {entry.canRestore && item("restore", t("libraryRestore"), { disabled })}
                {entry.canDeletePermanently &&
                  item("delete", t("libraryDeletePermanently"), { danger: true, disabled })}
                {!entry.canDeletePermanently && (
                  <p className="max-w-60 px-2.5 py-1.5 text-xs text-[var(--text-tertiary)]">
                    {t("libraryOriginalPreserved")}
                  </p>
                )}
              </>
            ) : (
              <>
                {(entry.assetSha256 || entry.assetRef || entry.canMaterialize) &&
                  item("go", t("libraryStartGo"), { disabled })}
                {canForward &&
                  entry.kind === "file" &&
                  item("forward", t("libraryForwardBtn"), { disabled })}
                {item("link", t("libraryLinkMaterial"), { disabled })}
                {item("tags", t("libraryEditTags"), { disabled })}
                {item("pin", entry.pinnedAt ? t("libraryUnpinBtn") : t("libraryPinBtn"), {
                  disabled,
                })}
                {item("trash", t("libraryTrashBtn"), { danger: true, disabled })}
              </>
            )}
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
