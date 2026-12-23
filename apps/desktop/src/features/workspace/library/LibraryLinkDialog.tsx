import { Link2, LoaderCircle, Search } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button, Modal } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { LibraryEntryView, LibraryOutcomeSearchItem } from "../../../lib/types";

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
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<LibraryOutcomeSearchItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setResults([]);
    setError(false);
  }, [entry?.id, open]);

  const entryId = entry?.id;
  useEffect(() => {
    if (!open || !entryId || !api) return;
    let active = true;
    const timer = window.setTimeout(() => {
      setLoading(true);
      setError(false);
      const searchPromise = api.searchLibraryOutcomes
        ? api.searchLibraryOutcomes(query.trim() || undefined, 20)
        : api.listOutcomes().then((list) =>
            list
              .filter(
                (o) =>
                  !query.trim() ||
                  o.title.toLowerCase().includes(query.trim().toLowerCase()),
              )
              .map((o) => ({
                id: o.id,
                title: o.title,
                kind: "standard",
                status: o.status,
              })),
          );
      void searchPromise
        .then((items) => {
          if (active) setResults(items);
        })
        .catch(() => {
          if (active) {
            setResults([]);
            setError(true);
          }
        })
        .finally(() => {
          if (active) setLoading(false);
        });
    }, 200);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [api, entryId, open, query]);

  const linkedById = useMemo(
    () => new Map((entry?.linkedOutcomes ?? []).map((linked) => [linked.id, linked])),
    [entry?.linkedOutcomes],
  );

  const changeLink = async (outcome: LibraryOutcomeSearchItem) => {
    if (!api || !entry || busyId) return;
    const linked = linkedById.get(outcome.id);
    if (linked && !linked.removable) return;
    setBusyId(outcome.id);
    setError(false);
    try {
      if (linked) {
        if (!api.removeLibraryEntryLink) return;
        const result = await api.removeLibraryEntryLink(entry.id, outcome.id);
        onChanged?.(result.entry);
      } else {
        if (!api.addLibraryEntryLink) return;
        const result = await api.addLibraryEntryLink(entry.id, outcome.id);
        onChanged?.(result);
      }
    } catch {
      setError(true);
    } finally {
      setBusyId(null);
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
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t("librarySearchOutcomes")}
          />
        </label>

        {loading && (
          <p
            className="flex items-center gap-2 text-sm text-[var(--text-secondary)]"
            role="status"
          >
            <LoaderCircle className="size-4 animate-spin" />
            {t("libraryLoadingOutcomes")}
          </p>
        )}

        {error && (
          <p className="text-sm text-[var(--status-danger-fg)]" role="alert">
            {t("libraryLinkUpdateFailed")}
          </p>
        )}

        {!loading && !error && results.length === 0 && (
          <p className="text-sm text-[var(--text-secondary)]">{t("libraryNoOutcomesFound")}</p>
        )}

        {results.length > 0 && (
          <div className="max-h-72 space-y-1.5 overflow-y-auto" role="list">
            {results.map((outcome) => {
              const linked = linkedById.get(outcome.id);
              const busy = busyId === outcome.id;
              return (
                <div
                  key={outcome.id}
                  className="flex items-center gap-2 rounded-md border border-[var(--border-subtle)] px-2.5 py-2"
                  role="listitem"
                >
                  <Link2
                    className="size-4 shrink-0 text-[var(--text-secondary)]"
                    aria-hidden="true"
                  />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium text-[var(--text-primary)]">
                      {outcome.title}
                    </p>
                    <p className="text-xs text-[var(--text-secondary)]">
                      {outcome.kind} · {outcome.status}
                    </p>
                  </div>
                  <Button
                    type="button"
                    size="xs"
                    variant={linked ? "ghost" : "secondary"}
                    disabled={busy || Boolean(linked && !linked.removable)}
                    onClick={() => void changeLink(outcome)}
                  >
                    {busy
                      ? linked
                        ? t("libraryRemoving")
                        : t("libraryLinking")
                      : linked
                        ? linked.removable
                          ? t("libraryRemoveLink")
                          : t("librarySystemLink")
                        : t("libraryAddLink")}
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
