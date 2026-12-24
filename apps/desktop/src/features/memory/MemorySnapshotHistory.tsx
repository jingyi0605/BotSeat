import { useEffect, useState } from "react";
import { ChevronLeft } from "lucide-react";
import { Badge, Button, Modal, Spinner } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { diffMemorySnapshot } from "../../lib/memory-diff";
import type { Locale } from "../../lib/theme";
import type {
  BotMemoryListResponse,
  BotMemorySnapshotDetail,
  BotMemorySnapshotSummary,
  MemorySnapshotChange,
  MemorySnapshotFact,
} from "../../lib/types";

const DAY_MS = 86_400_000;

function sourceLabelKey(source: string): AppMessageKey {
  switch (source) {
    case "bot":
    case "tool":
      return "memoryOriginTool";
    case "extract":
      return "memoryOriginExtract";
    case "curation":
      return "memoryOriginCuration";
    case "owner":
      return "memoryOriginOwner";
    case "template":
      return "memoryOriginTemplate";
    case "restore":
      return "memoryOriginRestore";
    case "baseline":
      return "memoryOriginBaseline";
    default:
      return "memoryOriginUnknown";
  }
}

function actionLabelKey(action: string): AppMessageKey {
  switch (action) {
    case "add":
      return "memoryHistoryOpAdd";
    case "replace":
      return "memoryHistoryOpReplace";
    case "retire":
      return "memoryHistoryOpRetire";
    case "forget":
      return "memoryHistoryOpForget";
    case "restore":
      return "memoryHistoryOpRestore";
    default:
      return "memoryHistoryOpAdd";
  }
}

function tierLabelKey(tier?: string): AppMessageKey {
  if (tier === "log") return "memoryKindLog";
  if (tier === "note") return "memoryKindNote";
  return "memoryKindProfile";
}

function countChanges(changes: readonly MemorySnapshotChange[]): Array<[string, number]> {
  const counts = new Map<string, number>();
  for (const ch of changes) {
    counts.set(ch.action, (counts.get(ch.action) ?? 0) + 1);
  }
  return [...counts.entries()];
}

export interface MemorySnapshotHistoryProps {
  api: WorkspaceApi | null;
  botId: string;
  locale: Locale;
  current: BotMemoryListResponse | null;
  pending: boolean;
  onRestore: (snapshotId: string) => Promise<boolean>;
}

export function MemorySnapshotHistory({
  api,
  botId,
  locale,
  current,
  pending,
  onRestore,
}: MemorySnapshotHistoryProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [history, setHistory] = useState<BotMemorySnapshotSummary[] | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<BotMemorySnapshotDetail | null>(null);
  const [compare, setCompare] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [error, setError] = useState(false);
  const [refreshSeq, setRefreshSeq] = useState(0);
  const [now, setNow] = useState(Date.now);

  useEffect(() => {
    if (!api?.listBotMemorySnapshots) {
      setHistory([]);
      return;
    }
    let cancelled = false;
    setError(false);
    void api
      .listBotMemorySnapshots(botId)
      .then((list) => {
        if (!cancelled) setHistory(list);
      })
      .catch(() => {
        if (!cancelled) setError(true);
      });
    return () => {
      cancelled = true;
    };
  }, [api, botId, current?.revision, refreshSeq]);

  useEffect(() => {
    if (!selectedId || !api?.getBotMemorySnapshot) return;
    let cancelled = false;
    setDetail(null);
    void api
      .getBotMemorySnapshot(botId, selectedId)
      .then((snap) => {
        if (!cancelled) setDetail(snap);
      })
      .catch(() => {
        if (!cancelled) setError(true);
      });
    return () => {
      cancelled = true;
    };
  }, [api, botId, selectedId, current?.revision, refreshSeq]);

  // Auto-hide expired pre_curation snapshots when their 7-day countdown reaches 0
  useEffect(() => {
    const nextExpiry = history
      ?.map((s) => (s.expiresAt ? new Date(s.expiresAt).getTime() : NaN))
      .filter((ts) => Number.isFinite(ts) && ts > now)
      .sort((a, b) => a - b)[0];
    if (!nextExpiry) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.max(1000, Math.min(nextExpiry - now, DAY_MS)));
    return () => clearTimeout(timer);
  }, [history, now]);

  const visible = history?.filter((entry) => {
    if (!entry.expiresAt) return true;
    const exp = new Date(entry.expiresAt).getTime();
    return Number.isNaN(exp) || exp > now;
  });

  const activeSummary = visible?.find((e) => e.id === selectedId) ?? null;
  const snapshot = activeSummary && detail?.id === activeSummary.id ? detail : null;
  const diff = snapshot ? diffMemorySnapshot(snapshot.facts, snapshot.currentActiveFacts) : null;

  const renderFactGroup = (label: string, facts: readonly MemorySnapshotFact[]) => (
    <section className="flex flex-col gap-1.5">
      <h4 className="text-caption font-medium text-[var(--text-secondary)]">
        {label} ({facts.length})
      </h4>
      {facts.length === 0 ? (
        <p className="text-caption text-[var(--text-tertiary)]">—</p>
      ) : (
        facts.map((fact) => (
          <p
            key={`${fact.logicalId}:${fact.tier}:${fact.fact}`}
            className="break-words rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] px-2.5 py-2 text-caption text-[var(--text-primary)]"
          >
            {fact.fact}{" "}
            <span className="text-[var(--text-tertiary)]">· {t(tierLabelKey(fact.tier))}</span>
          </p>
        ))
      )}
    </section>
  );

  if (history === null && !error) {
    return (
      <div className="flex flex-1 items-center justify-center py-10">
        <Spinner size={18} />
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto pr-0.5" data-testid="memory-snapshot-history">
      {error && (
        <div role="alert" className="flex items-center gap-2 text-caption text-[var(--status-danger-text)]">
          <span>{t("memoryHistoryLoadFailed")}</span>
          <Button variant="ghost" size="sm" onClick={() => setRefreshSeq((n) => n + 1)}>
            {t("retry")}
          </Button>
        </div>
      )}

      {activeSummary ? (
        <div className="flex flex-col gap-3">
          <button
            type="button"
            onClick={() => {
              setSelectedId(null);
              setCompare(false);
            }}
            className="inline-flex items-center gap-1 self-start rounded-[var(--radius-sm)] px-1.5 py-1 text-caption text-[var(--text-secondary)] hover:bg-[var(--bg-surface-subtle)] hover:text-[var(--text-primary)]"
          >
            <ChevronLeft size={14} />
            {t("dreamJournalSnapshots")}
          </button>

          {!snapshot ? (
            <div className="flex justify-center py-6">
              <Spinner size={16} />
            </div>
          ) : (
            <>
              <div className="flex flex-wrap items-center gap-2 text-body-sm text-[var(--text-primary)]">
                <span>{t(sourceLabelKey(snapshot.source))}</span>
                <span className="text-[var(--text-tertiary)]">·</span>
                <span className="text-caption text-[var(--text-secondary)]">
                  {new Date(snapshot.createdAt).toLocaleString(locale)}
                </span>
                {snapshot.kind === "pre_curation" && (
                  <Badge tone="warning">{t("memoryHistoryPreCurationBadge")}</Badge>
                )}
              </div>

              <div className="flex flex-col gap-2">
                {snapshot.changes.map((change, idx) => (
                  <div
                    key={idx}
                    className="flex flex-col gap-1 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-2.5 text-caption"
                  >
                    <strong className="font-medium text-[var(--text-primary)]">
                      {t(actionLabelKey(change.action))}
                    </strong>
                    <p className="break-words text-[var(--text-primary)]">
                      {change.action === "forget" || change.erased
                        ? t("memoryHistoryErased")
                        : (change.fact ?? change.previousFact ?? "—")}
                    </p>
                    {change.action === "replace" && change.previousFact && (
                      <p className="break-words text-[var(--text-secondary)]">
                        {t("memoryHistoryPrevFact")}:{" "}
                        {change.erased ? t("memoryHistoryErased") : change.previousFact}
                      </p>
                    )}
                    {change.reason && (
                      <p className="text-[var(--text-tertiary)]">
                        {tv("memoryHistoryReasonPrefix", { reason: change.reason })}
                      </p>
                    )}
                  </div>
                ))}
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => setCompare((v) => !v)}
                  data-testid="memory-snapshot-compare-btn"
                >
                  {compare ? t("memoryHistoryHideCompare") : t("memoryHistoryViewCompare")}
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={pending}
                  onClick={() => setConfirmOpen(true)}
                  data-testid="memory-snapshot-restore-btn"
                >
                  {t("memoryHistoryRestoreBtn")}
                </Button>
              </div>

              {compare && diff && (
                <div className="flex flex-col gap-3 pt-1" data-testid="memory-snapshot-diff-view">
                  {renderFactGroup(t("memoryHistoryDiffRemoved"), diff.removed)}
                  {renderFactGroup(t("memoryHistoryDiffAdded"), diff.added)}
                  {renderFactGroup(t("memoryHistoryDiffUnchanged"), diff.unchanged)}
                </div>
              )}

              <Modal
                open={confirmOpen}
                onOpenChange={(open) => {
                  if (!pending) setConfirmOpen(open);
                }}
                title={t("memoryHistoryRestoreTitle")}
                description={
                  snapshot.kind === "pre_curation"
                    ? t("memoryHistoryRestoreDescPreCuration")
                    : t("memoryHistoryRestoreDescRolling")
                }
                size="sm"
                closeLabel={t("close")}
                footer={
                  <div className="flex justify-end gap-2">
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={pending}
                      onClick={() => setConfirmOpen(false)}
                    >
                      {t("cancel")}
                    </Button>
                    <Button
                      variant="primary"
                      size="sm"
                      loading={pending}
                      onClick={async () => {
                        if (await onRestore(snapshot.id)) {
                          setConfirmOpen(false);
                          setSelectedId(null);
                          setCompare(false);
                          setRefreshSeq((n) => n + 1);
                        }
                      }}
                    >
                      {t("memoryHistoryRestoreConfirm")}
                    </Button>
                  </div>
                }
              />
            </>
          )}
        </div>
      ) : (
        <div className="flex flex-col gap-2">
          {visible && visible.length > 0 ? (
            visible.map((entry) => {
              const expMs = entry.expiresAt ? new Date(entry.expiresAt).getTime() : NaN;
              const daysLeft = Number.isFinite(expMs)
                ? Math.max(1, Math.ceil((expMs - now) / DAY_MS))
                : 7;
              const summaryCounts = countChanges(entry.changes);
              return (
                <button
                  key={entry.id}
                  type="button"
                  onClick={() => {
                    setSelectedId(entry.id);
                    setCompare(false);
                    setConfirmOpen(false);
                  }}
                  className="flex w-full flex-col gap-1 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-left transition-colors hover:border-[var(--border-subtle)] hover:bg-[var(--bg-surface-hover)]"
                >
                  <span className="text-caption text-[var(--text-tertiary)]">
                    {new Date(entry.createdAt).toLocaleString(locale)} · {t(sourceLabelKey(entry.source))}
                  </span>
                  {entry.kind === "pre_curation" ? (
                    <span className="flex flex-wrap items-center gap-1.5 text-caption text-[var(--text-primary)]">
                      <Badge tone="warning">{t("memoryHistoryPreCurationBadge")}</Badge>
                      <span>{tv("memoryHistoryFactCount", { count: entry.factCount })}</span>
                      <span className="text-[var(--text-tertiary)]">·</span>
                      <span className="text-[var(--text-secondary)]">
                        {tv("memoryHistoryDaysLeft", { count: daysLeft })}
                      </span>
                    </span>
                  ) : (
                    <span className="text-caption text-[var(--text-primary)]">
                      {summaryCounts.length > 0
                        ? summaryCounts
                            .map(([act, count]) => `${t(actionLabelKey(act))} ${count}`)
                            .join(" · ")
                        : tv("memoryHistoryFactCount", { count: entry.factCount })}
                    </span>
                  )}
                </button>
              );
            })
          ) : (
            <p className="py-10 text-center text-body-sm text-[var(--text-tertiary)]">
              {t("memoryHistoryEmpty")}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
