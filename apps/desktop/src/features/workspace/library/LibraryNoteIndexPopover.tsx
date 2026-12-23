import { ChevronRight, Link2, LoaderCircle } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { LibraryEntryView } from "../../../lib/types";
import { LibraryPopover } from "./LibraryPopover";

type RelatedMaterials = Map<string, LibraryEntryView[]>;

export function LibraryNoteIndexPopover({
  api,
  t,
  entry,
  onOpenOutcome,
  onOpenEntry,
  onDownload,
}: {
  api: WorkspaceApi | null;
  t: (key: AppMessageKey) => string;
  entry: LibraryEntryView;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenEntry?: (entry: LibraryEntryView) => void;
  onDownload?: (entry: LibraryEntryView) => void;
}) {
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [materials, setMaterials] = useState<RelatedMaterials>(new Map());
  const [error, setError] = useState(false);

  const links = useMemo(
    () => entry.linkedOutcomes.filter((link) => link.relation !== "self"),
    [entry.linkedOutcomes],
  );

  useEffect(() => {
    if (!open || entry.kind !== "note" || links.length === 0 || !api?.listLibraryEntries) return;
    let active = true;
    setLoading(true);
    setError(false);
    void Promise.all(
      links.map(async (link) => {
        const result = await api.listLibraryEntries!({ outcomeId: link.id, limit: 100 });
        return [
          link.id,
          result.items.filter(
            (item) =>
              item.kind === "file" &&
              item.sourceKind === "outcome_output" &&
              item.outcomeId === link.id,
          ),
        ] as const;
      }),
    )
      .then((results) => {
        if (active) setMaterials(new Map(results));
      })
      .catch(() => {
        if (active) {
          setMaterials(new Map());
          setError(true);
        }
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [api, entry.id, entry.kind, links, open]);

  if (links.length === 0) return null;

  const badgeText = entry.noteChildSummary
    ? `${t("libraryNoteSummaryLinkedPrefix")}${links.length}${t("libraryNoteSummaryLinkedMid")}${entry.noteChildSummary.deliverableCount}${t("libraryNoteSummaryLinkedSuffix")}`
    : String(new Set(links.map((link) => link.id)).size);

  return (
    <LibraryPopover
      open={open}
      onOpenChange={setOpen}
      align="end"
      className="w-[360px] max-w-[calc(100vw-32px)] p-3 space-y-3"
      trigger={({ toggle }) => (
        <button
          type="button"
          className="library-linked-badge"
          aria-label={t("libraryViewLinkedOutcomes")}
          aria-expanded={open}
          onClick={toggle}
        >
          <Link2 className="size-3 shrink-0" aria-hidden="true" />
          <span className="truncate">{badgeText}</span>
        </button>
      )}
    >
      <div>
        <h3 className="text-sm font-medium text-[var(--text-primary)]">
          {t("libraryLinkedOutcomesTitle")}
        </h3>
        <p className="text-xs text-[var(--text-secondary)]">
          {t("libraryLinkedOutcomesDesc")}
        </p>
      </div>
      <div className="max-h-80 space-y-2 overflow-y-auto">
        {links.map((link) => {
          const related = materials.get(link.id) ?? [];
          return (
            <section
              key={`${link.relation}:${link.id}`}
              className="rounded-md border border-[var(--border-subtle)] p-2"
            >
              <div className="flex items-start gap-2">
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm font-medium text-[var(--text-primary)]">
                    {link.title}
                  </p>
                  <p className="text-xs text-[var(--text-secondary)]">
                    {link.kind} · {link.status}
                  </p>
                </div>
                {onOpenOutcome && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    onClick={() => {
                      setOpen(false);
                      onOpenOutcome(link.id);
                    }}
                  >
                    {t("libraryOpenItem")}
                  </Button>
                )}
              </div>

              {entry.kind === "note" && (
                <div className="mt-2 space-y-1 border-t border-[var(--border-hairline)] pt-2">
                  <p className="text-xs text-[var(--text-secondary)]">
                    {t("libraryRelatedMaterials")}
                  </p>
                  {loading && !materials.has(link.id) && (
                    <p className="flex items-center gap-1 text-xs text-[var(--text-secondary)]">
                      <LoaderCircle className="size-3 animate-spin" />
                      {t("libraryLoadingMaterials")}
                    </p>
                  )}
                  {error && !materials.has(link.id) && (
                    <p className="text-xs text-[var(--status-danger-fg)]">
                      {t("libraryRelatedLoadFailed")}
                    </p>
                  )}
                  {!loading && !error && related.length === 0 && (
                    <p className="text-xs text-[var(--text-tertiary)]">
                      {t("libraryNoRelatedMaterials")}
                    </p>
                  )}
                  {related.map((material) => (
                    <div key={material.id} className="flex items-center gap-1">
                      <button
                        type="button"
                        className="flex w-full items-center gap-1 rounded px-1 py-1 text-left text-xs hover:bg-[var(--bg-surface-hover)]"
                        onClick={() => {
                          setOpen(false);
                          onOpenEntry?.(material);
                        }}
                      >
                        <ChevronRight className="size-3 shrink-0" aria-hidden="true" />
                        <span className="truncate">{material.title}</span>
                      </button>
                      {onDownload && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="xs"
                          onClick={() => onDownload(material)}
                        >
                          {t("libraryDownloadFile")}
                        </Button>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </section>
          );
        })}
      </div>
    </LibraryPopover>
  );
}
