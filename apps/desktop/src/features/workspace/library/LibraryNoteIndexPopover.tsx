import { ChevronRight, Link2, LoaderCircle } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "../../../components/ui";
import type { AppMessageKey } from "../../../i18n";
import type { WorkspaceApi } from "../../../lib/api-client";
import type { LibraryEntryView, LibraryLinkedOutcomeView } from "../../../lib/types";
import { LibraryPopover } from "./LibraryPopover";

type DeliverablesByOutcome = Map<string, LibraryEntryView[]>;

function LinkedOutcomeCard({
  link,
  isNote,
  deliverables,
  hasLoadedOutcome,
  fetching,
  failed,
  t,
  onOpenOutcome,
  onOpenEntry,
  onDownload,
}: {
  link: LibraryLinkedOutcomeView;
  isNote: boolean;
  deliverables: readonly LibraryEntryView[];
  hasLoadedOutcome: boolean;
  fetching: boolean;
  failed: boolean;
  t: (key: AppMessageKey) => string;
  onOpenOutcome?: () => void;
  onOpenEntry?: (item: LibraryEntryView) => void;
  onDownload?: (item: LibraryEntryView) => void;
}) {
  return (
    <section className="rounded-md border border-[var(--border-subtle)] p-2">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <p className="truncate text-sm font-medium text-[var(--text-primary)]">{link.title}</p>
          <p className="text-xs text-[var(--text-secondary)]">{`${link.kind} · ${link.status}`}</p>
        </div>
        {onOpenOutcome && (
          <Button type="button" variant="ghost" size="xs" onClick={onOpenOutcome}>
            {t("libraryOpenItem")}
          </Button>
        )}
      </div>

      {isNote && (
        <div className="mt-2 space-y-1 border-t border-[var(--border-hairline)] pt-2">
          <p className="text-xs text-[var(--text-secondary)]">{t("libraryRelatedMaterials")}</p>
          {fetching && !hasLoadedOutcome && (
            <p className="flex items-center gap-1 text-xs text-[var(--text-secondary)]">
              <LoaderCircle className="size-3 animate-spin" />
              {t("libraryLoadingMaterials")}
            </p>
          )}
          {failed && !hasLoadedOutcome && (
            <p className="text-xs text-[var(--status-danger-fg)]">
              {t("libraryRelatedLoadFailed")}
            </p>
          )}
          {!fetching && !failed && deliverables.length === 0 && (
            <p className="text-xs text-[var(--text-tertiary)]">
              {t("libraryNoRelatedMaterials")}
            </p>
          )}
          {deliverables.map((artifact) => (
            <div key={artifact.id} className="flex items-center gap-1">
              <button
                type="button"
                className="flex w-full items-center gap-1 rounded px-1 py-1 text-left text-xs hover:bg-[var(--bg-surface-hover)]"
                onClick={() => onOpenEntry?.(artifact)}
              >
                <ChevronRight className="size-3 shrink-0" aria-hidden="true" />
                <span className="truncate">{artifact.title}</span>
              </button>
              {onDownload && (
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => onDownload(artifact)}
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
}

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
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [fetching, setFetching] = useState(false);
  const [deliverablesByOutcome, setDeliverablesByOutcome] = useState<DeliverablesByOutcome>(
    () => new Map(),
  );
  const [failed, setFailed] = useState(false);

  const externalOutcomes = useMemo(() => {
    const out: LibraryLinkedOutcomeView[] = [];
    for (const item of entry.linkedOutcomes) {
      if (item.relation !== "self") out.push(item);
    }
    return out;
  }, [entry.linkedOutcomes]);

  useEffect(() => {
    if (
      !popoverOpen ||
      entry.kind !== "note" ||
      externalOutcomes.length === 0 ||
      !api?.listLibraryEntries
    ) {
      return undefined;
    }

    let mounted = true;
    setFetching(true);
    setFailed(false);

    void Promise.all(
      externalOutcomes.map(async (outcomeLink) => {
        const res = await api.listLibraryEntries!({ outcomeId: outcomeLink.id, limit: 100 });
        const outputs = res.items.filter(
          (row) =>
            row.kind === "file" &&
            row.sourceKind === "outcome_output" &&
            row.outcomeId === outcomeLink.id,
        );
        return [outcomeLink.id, outputs] as const;
      }),
    )
      .then((pairs) => {
        if (mounted) setDeliverablesByOutcome(new Map(pairs));
      })
      .catch(() => {
        if (mounted) {
          setDeliverablesByOutcome(new Map());
          setFailed(true);
        }
      })
      .finally(() => {
        if (mounted) setFetching(false);
      });

    return () => {
      mounted = false;
    };
  }, [api, entry.id, entry.kind, externalOutcomes, popoverOpen]);

  if (externalOutcomes.length === 0) return null;

  const badgeLabel = entry.noteChildSummary
    ? `${t("libraryNoteSummaryLinkedPrefix")}${externalOutcomes.length}${t("libraryNoteSummaryLinkedMid")}${entry.noteChildSummary.deliverableCount}${t("libraryNoteSummaryLinkedSuffix")}`
    : String(new Set(externalOutcomes.map((item) => item.id)).size);

  return (
    <LibraryPopover
      open={popoverOpen}
      onOpenChange={setPopoverOpen}
      align="end"
      className="w-[360px] max-w-[calc(100vw-32px)] space-y-3 p-3"
      trigger={({ toggle }) => (
        <button
          type="button"
          className="library-linked-badge"
          aria-label={t("libraryViewLinkedOutcomes")}
          aria-expanded={popoverOpen}
          onClick={toggle}
        >
          <Link2 className="size-3 shrink-0" aria-hidden="true" />
          <span className="truncate">{badgeLabel}</span>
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
        {externalOutcomes.map((outcomeLink) => (
          <LinkedOutcomeCard
            key={`${outcomeLink.relation}:${outcomeLink.id}`}
            link={outcomeLink}
            isNote={entry.kind === "note"}
            deliverables={deliverablesByOutcome.get(outcomeLink.id) ?? []}
            hasLoadedOutcome={deliverablesByOutcome.has(outcomeLink.id)}
            fetching={fetching}
            failed={failed}
            t={t}
            onOpenOutcome={
              onOpenOutcome
                ? () => {
                    setPopoverOpen(false);
                    onOpenOutcome(outcomeLink.id);
                  }
                : undefined
            }
            onOpenEntry={
              onOpenEntry
                ? (artifact) => {
                    setPopoverOpen(false);
                    onOpenEntry(artifact);
                  }
                : undefined
            }
            onDownload={onDownload}
          />
        ))}
      </div>
    </LibraryPopover>
  );
}
