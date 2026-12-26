import { Link2, LoaderCircle, Search } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button, Modal } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type {
  LibraryEntryView,
  LibraryLinkedOutcomeView,
  LibraryOutcomeSearchItem,
} from "../../../lib/types";

function actionButtonCaption(
  existing: LibraryLinkedOutcomeView | undefined,
  pending: boolean,
  t: (key: AppMessageKey) => string,
): string {
  if (pending) return existing ? t("libraryRemoving") : t("libraryLinking");
  if (!existing) return t("libraryAddLink");
  return existing.removable ? t("libraryRemoveLink") : t("librarySystemLink");
}

export function LibraryLinkDialog({
  api,
  t,
  open,
  onOpenChange,
  entry,
  onChanged,
}: {
  api: WorkspaceApi | null;
  t: (key: AppMessageKey) => string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  entry: LibraryEntryView | null;
  onChanged?: (entry: LibraryEntryView) => void;
}) {
  const [searchText, setSearchText] = useState("");
  const [matches, setMatches] = useState<LibraryOutcomeSearchItem[]>([]);
  const [fetching, setFetching] = useState(false);
  const [failed, setFailed] = useState(false);
  const [pendingId, setPendingId] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setSearchText("");
    setMatches([]);
    setFailed(false);
  }, [entry?.id, open]);

  const currentEntryId = entry?.id;
  useEffect(() => {
    if (!open || !currentEntryId || !api) return;
    let mounted = true;
    const handle = window.setTimeout(() => {
      setFetching(true);
      setFailed(false);
      const needle = searchText.trim();
      const lookup = api.searchLibraryOutcomes
        ? api.searchLibraryOutcomes(needle || undefined, 20)
        : api.listOutcomes().then((items) =>
            items
              .filter(
                (item) => !needle || item.title.toLowerCase().includes(needle.toLowerCase()),
              )
              .map((item) => ({
                id: item.id,
                title: item.title,
                kind: "standard",
                status: item.status,
              })),
          );
      void lookup
        .then((rows) => {
          if (!mounted) return;
          const filtered = rows.filter((row) => {
            if (entry?.outcomeId && row.id === entry.outcomeId) return false;
            if (entry?.kind === "note" && row.kind === "note") return false;
            return true;
          });
          setMatches(filtered);
        })
        .catch(() => {
          if (mounted) {
            setMatches([]);
            setFailed(true);
          }
        })
        .finally(() => {
          if (mounted) setFetching(false);
        });
    }, 200);
    return () => {
      mounted = false;
      window.clearTimeout(handle);
    };
  }, [api, currentEntryId, open, searchText]);

  const existingLinkMap = useMemo(() => {
    const table = new Map<string, LibraryLinkedOutcomeView>();
    if (entry?.linkedOutcomes) {
      for (const item of entry.linkedOutcomes) {
        table.set(item.id, item);
      }
    }
    return table;
  }, [entry?.linkedOutcomes]);

  const toggleOutcomeLink = async (candidate: LibraryOutcomeSearchItem) => {
    if (!api || !entry || pendingId) return;
    const current = existingLinkMap.get(candidate.id);
    if (current && !current.removable) return;

    setPendingId(candidate.id);
    setFailed(false);
    try {
      if (current) {
        if (!api.removeLibraryEntryLink) return;
        const res = await api.removeLibraryEntryLink(entry.id, candidate.id);
        onChanged?.(res.entry);
      } else {
        if (!api.addLibraryEntryLink) return;
        const updated = await api.addLibraryEntryLink(entry.id, candidate.id);
        onChanged?.(updated);
      }
    } catch {
      setFailed(true);
    } finally {
      setPendingId(null);
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="md"
      title={t("libraryLinkMaterial")}
      description={t("libraryLinkDialogDesc")}
      closeLabel={t("close")}
      footer={
        <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
          {t("close")}
        </Button>
      }
    >
      <div className="space-y-3">
        <label className="flex items-center gap-2 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] px-2.5 py-2">
          <Search className="size-4 text-[var(--text-secondary)]" aria-hidden="true" />
          <span className="sr-only">{t("librarySearchOutcomes")}</span>
          <input
            autoFocus
            className="min-w-0 flex-1 bg-transparent text-sm text-[var(--text-primary)] outline-none"
            placeholder={t("librarySearchOutcomes")}
            value={searchText}
            onChange={(ev) => setSearchText(ev.target.value)}
          />
        </label>

        {fetching && (
          <p
            className="flex items-center gap-2 text-sm text-[var(--text-secondary)]"
            role="status"
          >
            <LoaderCircle className="size-4 animate-spin" />
            {t("libraryLoadingOutcomes")}
          </p>
        )}

        {failed && (
          <p className="text-sm text-[var(--status-danger-fg)]" role="alert">
            {t("libraryLinkUpdateFailed")}
          </p>
        )}

        {!fetching && !failed && matches.length === 0 && (
          <p className="text-sm text-[var(--text-secondary)]">{t("libraryNoOutcomesFound")}</p>
        )}

        {matches.length > 0 && (
          <div className="max-h-72 space-y-1.5 overflow-y-auto" role="list">
            {matches.map((candidate) => {
              const existing = existingLinkMap.get(candidate.id);
              const isPending = pendingId === candidate.id;
              const isLockedSystemLink = Boolean(existing && !existing.removable);
              return (
                <div
                  key={candidate.id}
                  className="flex items-center gap-2 rounded-md border border-[var(--border-subtle)] px-2.5 py-2"
                  role="listitem"
                >
                  <Link2
                    className="size-4 shrink-0 text-[var(--text-secondary)]"
                    aria-hidden="true"
                  />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium text-[var(--text-primary)]">
                      {candidate.title}
                    </p>
                    <p className="text-xs text-[var(--text-secondary)]">
                      {`${candidate.kind} · ${candidate.status}`}
                    </p>
                  </div>
                  <Button
                    type="button"
                    size="xs"
                    variant={existing ? "ghost" : "secondary"}
                    disabled={isPending || isLockedSystemLink}
                    onClick={() => void toggleOutcomeLink(candidate)}
                  >
                    {actionButtonCaption(existing, isPending, t)}
                  </Button>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </Modal>
  );
}
