import { useEffect, useState } from "react";
import { Eye, FileSpreadsheet, FileText, FolderOpen, Pin, RotateCcw, Trash2 } from "lucide-react";
import { Badge, Button, Card, SearchInput, SegmentedControl, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { LibraryItem, PreviewDocumentTarget } from "../../lib/types";

export interface LibraryViewProps {
  api: WorkspaceApi | null;
  locale?: Locale;
  enterprisePaused: boolean;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
}

export function LibraryView({
  api,
  locale = "zh-CN",
  enterprisePaused,
  onPreviewDocument,
}: LibraryViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [items, setItems] = useState<LibraryItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [tab, setTab] = useState<"active" | "pinned" | "trash">("active");
  const [query, setQuery] = useState("");

  useEffect(() => {
    if (!api) return;
    let cancelled = false;
    setLoading(true);
    void api
      .listLibrary()
      .then((list) => {
        if (!cancelled) setItems(list);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api]);

  const updateItem = async (id: string, patch: { pinned?: boolean; trashed?: boolean }) => {
    if (!api) return;
    const updated = await api.updateLibraryItem(id, patch);
    setItems((prev) => prev.map((it) => (it.id === updated.id ? updated : it)));
  };

  const filtered = items.filter((item) => {
    if (tab === "trash" ? !item.trashed : item.trashed) return false;
    if (tab === "pinned" && !item.pinned) return false;
    if (!query.trim()) return true;
    const q = query.trim().toLowerCase();
    return item.name.toLowerCase().includes(q) || item.sourceLabel.toLowerCase().includes(q);
  });

  if (loading && items.length === 0) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{t("libraryLoading")}</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[920px] mx-auto space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <FolderOpen className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
            <h2 className="text-h1 text-[var(--text-primary)]">{t("libraryTitle")}</h2>
          </div>
          <SegmentedControl<"active" | "pinned" | "trash">
            ariaLabel="Library filter"
            size="xs"
            value={tab}
            onChange={setTab}
            options={[
              {
                value: "active",
                label: `${t("libraryAllTab")} (${items.filter((i) => !i.trashed).length})`,
              },
              {
                value: "pinned",
                label: `${t("libraryPinnedTab")} (${items.filter((i) => !i.trashed && i.pinned).length})`,
              },
              {
                value: "trash",
                label: `${t("libraryTrashTab")} (${items.filter((i) => i.trashed).length})`,
              },
            ]}
          />
        </div>

        <SearchInput
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("librarySearchPlaceholder")}
          shortcutHint=""
        />

        {filtered.length === 0 ? (
          <Card className="p-8 text-center text-body-sm text-[var(--text-secondary)]">
            {t("libraryEmpty")}
          </Card>
        ) : (
          <div className="space-y-2">
            {filtered.map((item) => (
              <Card key={item.id} className="p-3.5 flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-3 min-w-0">
                  <span className="bs-card-icon" data-tone={item.kind === "spreadsheet" ? "success" : "info"}>
                    {item.kind === "spreadsheet" ? (
                      <FileSpreadsheet strokeWidth={1.75} />
                    ) : (
                      <FileText strokeWidth={1.75} />
                    )}
                  </span>
                  <div className="min-w-0">
                    <div className="flex items-center gap-2">
                      <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                        {item.name}
                      </span>
                      {item.pinned && !item.trashed && (
                        <Badge tone="accent" size="sm">
                          {t("libraryPinnedBadge")}
                        </Badge>
                      )}
                    </div>
                    <div className="text-micro text-[var(--text-tertiary)] tabular-nums">
                      {item.sourceLabel} · {item.sizeLabel} · {item.updatedAt}
                    </div>
                  </div>
                </div>

                <div className="flex items-center gap-1.5">
                  {onPreviewDocument && (
                    <Button
                      variant="secondary"
                      size="xs"
                      leftIcon={<Eye strokeWidth={1.75} />}
                      onClick={() =>
                        onPreviewDocument({
                          id: item.id,
                          assetSha256: item.id,
                          name: item.name,
                          mimeType:
                            item.kind === "pdf"
                              ? "application/pdf"
                              : item.kind === "spreadsheet"
                                ? "text/csv"
                                : item.kind === "doc"
                                  ? "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                                  : "text/plain",
                          sizeLabel: item.sizeLabel,
                          sourceLabel: item.sourceLabel,
                        })
                      }
                    >
                      {t("previewOpenBtn")}
                    </Button>
                  )}
                  {!item.trashed ? (
                    <>
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={enterprisePaused}
                        leftIcon={<Pin strokeWidth={1.75} />}
                        onClick={() => void updateItem(item.id, { pinned: !item.pinned })}
                      >
                        {item.pinned ? t("libraryUnpinBtn") : t("libraryPinBtn")}
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={enterprisePaused}
                        leftIcon={<Trash2 strokeWidth={1.75} />}
                        onClick={() => void updateItem(item.id, { trashed: true, pinned: false })}
                      >
                        {t("libraryTrashBtn")}
                      </Button>
                    </>
                  ) : (
                    <Button
                      variant="primary"
                      size="xs"
                      disabled={enterprisePaused}
                      leftIcon={<RotateCcw strokeWidth={1.75} />}
                      onClick={() => void updateItem(item.id, { trashed: false })}
                    >
                      {t("libraryRestoreBtn")}
                    </Button>
                  )}
                </div>
              </Card>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
