import { useEffect, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Info, Plus, RefreshCw, Search, Trash2 } from "lucide-react";
import {
  Badge,
  Button,
  IconButton,
  Input,
  Modal,
  SearchInput,
  SegmentedControl,
  Select,
  Spinner,
  Tooltip,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { subscribeMemoryRefresh } from "../../lib/memory-events";
import {
  createMemoryView,
  isValidMemoryContent,
  isValidMemoryReason,
  MAX_MEMORY_CONTENT_CHARS,
  MAX_MEMORY_REASON_CHARS,
  type MemoryViewState,
} from "../../lib/memory-view";
import type { Locale } from "../../lib/theme";
import type { BotMemoryCreateInput, BotMemoryEntry, BotSummary } from "../../lib/types";
import { DreamCard } from "./DreamCard";
import { DreamJournal } from "./DreamJournal";

type MemoryTab = "memories" | "history";

function originLabelKey(origin?: string): AppMessageKey {
  switch (origin) {
    case "tool":
    case "bot":
      return "memoryOriginTool";
    case "extract":
      return "memoryOriginExtract";
    case "template":
      return "memoryOriginTemplate";
    case "owner":
      return "memoryOriginOwner";
    case "curation":
      return "memoryOriginCuration";
    default:
      return "memoryOriginUnknown";
  }
}

function tierLabelKey(tier: BotMemoryEntry["tier"]): AppMessageKey {
  if (tier === "log") return "memoryKindLog";
  if (tier === "note") return "memoryKindNote";
  return "memoryKindProfile";
}

export interface BotMemoryModalProps {
  api: WorkspaceApi | null;
  bot: Pick<BotSummary, "id" | "name">;
  locale: Locale;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

export function BotMemoryModal({
  api,
  bot,
  locale,
  open,
  onOpenChange,
}: BotMemoryModalProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [tab, setTab] = useState<MemoryTab>("memories");
  const [state, setState] = useState<MemoryViewState>({
    data: null,
    loading: true,
    error: null,
    pending: null,
  });
  const [query, setQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [newIds, setNewIds] = useState<Set<string>>(() => new Set());
  const [deleteTarget, setDeleteTarget] = useState<BotMemoryEntry | "all" | null>(null);
  const [editor, setEditor] = useState<{
    original?: BotMemoryEntry;
    draft: BotMemoryCreateInput;
  } | null>(null);
  const [duplicate, setDuplicate] = useState(false);
  const [focusDreamId, setFocusDreamId] = useState<string | null>(null);

  const controllerRef = useRef<ReturnType<typeof createMemoryView> | null>(null);

  useEffect(() => {
    if (!open || !api?.listBotMemories) return;
    let previousIds: Set<string> | null = null;
    setTab("memories");
    setFocusDreamId(null);
    setQuery("");
    setSearchOpen(false);
    setSelectedId(null);
    setNewIds(new Set());
    setDeleteTarget(null);
    setEditor(null);

    const view = createMemoryView({
      load: () => api.listBotMemories!(bot.id),
      remove: async (id) => {
        if (id) await api.deleteBotMemory?.(bot.id, id);
        else await api.clearBotMemories?.(bot.id);
      },
      create: api.createBotMemory ? (input) => api.createBotMemory!(bot.id, input) : undefined,
      update: api.updateBotMemory
        ? (id, input) => api.updateBotMemory!(bot.id, id, input)
        : undefined,
      restore: api.restoreBotMemorySnapshot
        ? (snapId) => api.restoreBotMemorySnapshot!(bot.id, snapId)
        : undefined,
      messages: {
        loadFailed: t("memoryLoadFailed"),
        deleteFailed: t("memoryDeleteFailed"),
        saveFailed: t("memorySaveFailed"),
        restoreFailed: t("memoryRestoreFailed"),
        conflict: t("memoryEditorConflict"),
      },
      change: (next) => {
        setState(next);
        if (!next.data || next.loading) return;
        const ids = new Set(next.data.memories.map((m) => m.id));
        if (previousIds) {
          const added = [...ids].filter((id) => !previousIds!.has(id));
          setNewIds((cur) => new Set([...cur, ...added].filter((id) => ids.has(id))));
        }
        previousIds = ids;
      },
    });
    controllerRef.current = view;
    void view.refresh();

    let timer: ReturnType<typeof setTimeout> | undefined;
    const unsub = subscribeMemoryRefresh((id) => {
      if (id !== null && id !== bot.id) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => void view.refresh(), 50);
    });
    const onFocus = () => void view.refresh();
    window.addEventListener("focus", onFocus);

    return () => {
      view.stop();
      controllerRef.current = null;
      if (timer) clearTimeout(timer);
      unsub();
      window.removeEventListener("focus", onFocus);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, bot.id, open]);

  const memories = state.data?.memories ?? [];
  const filtered = memories.filter((m) =>
    m.fact.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  );
  const selectedEntry = selectedId ? (memories.find((m) => m.id === selectedId) ?? null) : null;

  const original = editor?.original;
  const currentForEdit = original ? memories.find((m) => m.id === original.id) : undefined;
  const editConflict = Boolean(
    original &&
      (!currentForEdit ||
        currentForEdit.fact !== original.fact ||
        currentForEdit.tier !== original.tier),
  );

  const openEditor = (memory?: BotMemoryEntry) => {
    setDuplicate(false);
    setEditor({
      original: memory,
      draft: {
        content: memory?.fact ?? "",
        kind: memory?.tier === "log" ? "log" : "profile",
        reason: "",
      },
    });
  };

  const saveEditor = async () => {
    if (
      !editor ||
      editConflict ||
      !isValidMemoryContent(editor.draft.content) ||
      !isValidMemoryReason(editor.draft.reason)
    ) {
      return;
    }
    const reason = editor.draft.reason?.trim() || undefined;
    const res = editor.original
      ? await controllerRef.current?.update(editor.original.id, {
          content: editor.draft.content,
          kind: editor.draft.kind,
          expectedFactHash: editor.original.factHash || undefined,
          reason,
        })
      : await controllerRef.current?.create({
          content: editor.draft.content,
          kind: editor.draft.kind,
          reason,
        });
    if (!res) return;
    if (!editor.original && res.duplicate) {
      setDuplicate(true);
      return;
    }
    setSelectedId(res.memory?.id ?? editor.original?.id ?? null);
    setEditor(null);
  };

  const confirmDelete = async () => {
    if (!deleteTarget) return;
    const ok = await controllerRef.current?.remove(
      deleteTarget === "all" ? undefined : deleteTarget.id,
    );
    if (ok) {
      setSelectedId(null);
      setDeleteTarget(null);
    }
  };

  return (
    <>
      <Modal
        open={open}
        onOpenChange={(next) => {
          if (!state.pending) onOpenChange(next);
        }}
        title={
          <span className="inline-flex items-center gap-1.5">
            <span>{tv("memoryModalTitle", { name: bot.name })}</span>
            <Tooltip content={t("memoryModalSubtitle")} side="bottom">
              <span
                aria-label={t("memoryModalSubtitle")}
                data-testid="memory-modal-tips-btn"
                className="inline-flex size-5 cursor-help items-center justify-center rounded-full text-[var(--text-tertiary)] transition-colors hover:bg-[var(--bg-surface-subtle)] hover:text-[var(--text-secondary)]"
              >
                <Info size={14} strokeWidth={1.8} />
              </span>
            </Tooltip>
          </span>
        }
        headerActions={
          tab === "memories" && !selectedEntry ? (
            <>
              <IconButton
                label={t("memoryAddBtn")}
                size="sm"
                pill
                disabled={Boolean(state.pending)}
                onClick={() => openEditor()}
                data-testid="memory-add-btn"
              >
                <Plus size={15} strokeWidth={1.8} />
              </IconButton>
              <IconButton
                label={t("memoryRefreshBtn")}
                size="sm"
                pill
                disabled={Boolean(state.pending)}
                onClick={() => void controllerRef.current?.refresh()}
              >
                <RefreshCw size={14} strokeWidth={1.8} />
              </IconButton>
              <IconButton
                label={t("memorySearchPlaceholder")}
                variant={searchOpen ? "secondary" : "ghost"}
                size="sm"
                pill
                aria-pressed={searchOpen}
                onClick={() => {
                  setSearchOpen((prev) => {
                    if (prev) setQuery("");
                    return !prev;
                  });
                }}
                data-testid="memory-search-toggle-btn"
              >
                <Search size={14} strokeWidth={1.8} />
              </IconButton>
            </>
          ) : undefined
        }
        maxWidthClass="max-w-[680px]"
        closeLabel={t("close")}
        fullScreenOnMobile
        className="h-[min(640px,calc(100dvh-40px))]"
      >
        <div className="flex h-full min-h-0 flex-col gap-3" data-testid="bot-memory-modal-body">
          <SegmentedControl<MemoryTab>
            ariaLabel={tv("memoryModalTitle", { name: bot.name })}
            size="sm"
            fullWidth
            value={tab}
            onChange={(next) => {
              if (!state.pending) {
                setTab(next);
                if (next !== "memories") {
                  setSearchOpen(false);
                  setQuery("");
                }
              }
            }}
            options={[
              { value: "memories", label: t("memoryTabMemories") },
              { value: "history", label: t("memoryTabHistory") },
            ]}
          />

          {tab === "history" ? (
            <DreamJournal
              api={api}
              botId={bot.id}
              locale={locale}
              current={state.data}
              pending={Boolean(state.pending)}
              focusDreamId={focusDreamId}
              onFocusConsumed={() => setFocusDreamId(null)}
              onMemoriesChanged={() => void controllerRef.current?.refresh()}
              onRestore={async (snapId) => {
                const ok = await controllerRef.current?.restore(snapId);
                if (ok) setSelectedId(null);
                return Boolean(ok);
              }}
            />
          ) : selectedEntry ? (
            <div className="flex min-h-0 flex-1 flex-col gap-3">
              <button
                type="button"
                onClick={() => setSelectedId(null)}
                className="inline-flex items-center gap-1 self-start rounded-[var(--radius-sm)] px-1.5 py-1 text-caption text-[var(--text-secondary)] hover:bg-[var(--bg-surface-subtle)] hover:text-[var(--text-primary)]"
              >
                <ChevronLeft size={14} />
                {t("memoryBackAll")}
              </button>

              <div className="min-h-0 flex-1 overflow-y-auto">
                <div className="mb-1.5 px-1 text-caption text-[var(--text-secondary)]">
                  {t("memoryDetailContent")}
                </div>
                <p className="whitespace-pre-wrap break-words rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm leading-relaxed text-[var(--text-primary)]">
                  {selectedEntry.fact}
                </p>
                <p className="mt-2 px-1 text-caption text-[var(--text-tertiary)]">
                  {t(tierLabelKey(selectedEntry.tier))} ·{" "}
                  {selectedEntry.createdAt.slice(0, 10)} ·{" "}
                  {t(originLabelKey(selectedEntry.origin))}
                </p>

                <div className="mt-4 flex flex-wrap items-center gap-2">
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={Boolean(state.pending)}
                    onClick={() => openEditor(selectedEntry)}
                    data-testid="memory-detail-edit-btn"
                  >
                    {t("memoryEditBtn")}
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={Boolean(state.pending)}
                    className="text-[var(--status-danger-text)]"
                    onClick={() => setDeleteTarget(selectedEntry)}
                  >
                    <Trash2 size={14} />
                    {t("memoryDeleteBtn")}
                  </Button>
                </div>
              </div>
            </div>
          ) : (
            <div className="flex min-h-0 flex-1 flex-col gap-3">
              <DreamCard
                api={api}
                botId={bot.id}
                locale={locale}
                onMemoriesChanged={() => void controllerRef.current?.refresh()}
                onOpenDream={(dreamId) => {
                  if (state.pending) return;
                  setFocusDreamId(dreamId);
                  setTab("history");
                }}
              />

              {searchOpen && (
                <SearchInput
                  autoFocus
                  aria-label={t("memorySearchPlaceholder")}
                  placeholder={t("memorySearchPlaceholder")}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  onClear={() => setQuery("")}
                />
              )}

              {state.loading ? (
                <div className="flex flex-1 items-center justify-center py-10">
                  <Spinner size={18} />
                </div>
              ) : filtered.length > 0 ? (
                <div className="min-h-0 flex-1 overflow-y-auto">
                  <ul className="divide-y divide-[var(--border-hairline)] rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2.5">
                    {filtered.map((memory) => (
                      <li key={memory.id} className="group flex items-center gap-1">
                        <button
                          type="button"
                          onClick={() => {
                            setSelectedId(memory.id);
                            setNewIds((cur) => {
                              const next = new Set(cur);
                              next.delete(memory.id);
                              return next;
                            });
                          }}
                          className="flex min-h-[52px] min-w-0 flex-1 items-center gap-2 py-2 text-left outline-none focus-visible:shadow-[var(--shadow-focus)]"
                        >
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-body-sm text-[var(--text-primary)]">
                              {memory.fact}
                            </span>
                            <span className="mt-0.5 block text-caption text-[var(--text-tertiary)]">
                              {t(tierLabelKey(memory.tier))} · {memory.createdAt.slice(0, 10)} ·{" "}
                              {t(originLabelKey(memory.origin))}
                            </span>
                          </span>
                          {newIds.has(memory.id) && (
                            <Badge tone="accent">{t("memoryNewBadge")}</Badge>
                          )}
                          <ChevronRight size={14} className="shrink-0 text-[var(--text-tertiary)]" />
                        </button>
                        <IconButton
                          label={t("memoryDeleteBtn")}
                          size="sm"
                          disabled={Boolean(state.pending)}
                          onClick={() => setDeleteTarget(memory)}
                          className="opacity-0 transition-opacity group-hover:opacity-100 focus:opacity-100"
                        >
                          <Trash2 size={14} strokeWidth={1.75} />
                        </IconButton>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : (
                <p className="flex-1 py-10 text-center text-body-sm text-[var(--text-tertiary)]">
                  {state.data?.total
                    ? t("memoryNoMatch")
                    : state.error
                      ? t("memoryUnavailable")
                      : t("memoryEmpty")}
                </p>
              )}

              {selectedId && !selectedEntry && state.data && (
                <p role="status" className="text-caption text-[var(--text-secondary)]">
                  {t("memorySelectedGone")}
                </p>
              )}
            </div>
          )}

          {state.error && (
            <p role="alert" className="text-caption text-[var(--status-danger-text)]">
              {state.error}
            </p>
          )}

          {tab === "memories" && (
            <div className="flex shrink-0 items-center justify-between gap-3 border-t border-[var(--border-hairline)] pt-3">
              <p aria-live="polite" className="text-caption text-[var(--text-secondary)]">
                {state.data
                  ? state.data.total === 1
                    ? t("memoryCountSingle")
                    : tv("memoryCountMany", { count: state.data.total })
                  : ""}
                {newIds.size > 0 && (
                  <span className="ml-1.5">· {tv("memoryCountNew", { count: newIds.size })}</span>
                )}
              </p>
              <Button
                variant="ghost"
                size="sm"
                disabled={!state.data?.total || Boolean(state.pending)}
                onClick={() => setDeleteTarget("all")}
                className="text-[var(--text-secondary)] hover:text-[var(--status-danger-text)]"
                data-testid="memory-clear-all-btn"
              >
                {t("memoryClearAllBtn")}
              </Button>
            </div>
          )}

          {tab === "memories" && state.data && state.data.total > state.data.limit && (
            <p className="text-caption text-[var(--text-tertiary)]">
              {tv("memoryLimitNotice", { limit: state.data.limit, total: state.data.total })}
            </p>
          )}
        </div>
      </Modal>

      {/* Delete / Clear confirmation modal */}
      <Modal
        open={deleteTarget !== null}
        onOpenChange={(next) => {
          if (!next && !state.pending) setDeleteTarget(null);
        }}
        title={
          deleteTarget === "all"
            ? tv("memoryClearConfirmTitle", { name: bot.name })
            : t("memoryDeleteConfirmTitle")
        }
        description={
          deleteTarget === "all" ? t("memoryClearConfirmDesc") : t("memoryDeleteConfirmDesc")
        }
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={Boolean(state.pending)}
              onClick={() => setDeleteTarget(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={Boolean(state.pending)}
              onClick={() => void confirmDelete()}
              data-testid="memory-confirm-delete-btn"
            >
              {state.pending
                ? t("memoryConfirmDeleting")
                : deleteTarget === "all"
                  ? t("memoryClearAllConfirmBtn")
                  : t("memoryDeleteBtn")}
            </Button>
          </div>
        }
      >
        {deleteTarget && deleteTarget !== "all" && (
          <p className="max-h-40 overflow-y-auto break-words rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm text-[var(--text-primary)]">
            {deleteTarget.fact}
          </p>
        )}
      </Modal>

      {/* Add / Edit memory modal */}
      <Modal
        open={editor !== null}
        onOpenChange={(next) => {
          if (!next && !state.pending) setEditor(null);
        }}
        title={editor?.original ? t("memoryEditorEditTitle") : t("memoryEditorAddTitle")}
        description={t("memoryEditorDesc")}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={Boolean(state.pending)}
              onClick={() => setEditor(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={Boolean(state.pending)}
              disabled={
                !editor ||
                editConflict ||
                !isValidMemoryContent(editor.draft.content) ||
                !isValidMemoryReason(editor.draft.reason)
              }
              onClick={() => void saveEditor()}
              data-testid="memory-editor-save-btn"
            >
              {t("save")}
            </Button>
          </div>
        }
      >
        {editor && (
          <div className="flex flex-col gap-3">
            <div className="flex flex-col gap-1">
              <label htmlFor="memory-content-input" className="text-caption text-[var(--text-secondary)]">
                {t("memoryEditorContentLabel")}
              </label>
              <textarea
                id="memory-content-input"
                className="bs-inspector-textarea min-h-24 resize-y"
                disabled={Boolean(state.pending)}
                value={editor.draft.content}
                onChange={(e) => {
                  setDuplicate(false);
                  setEditor({ ...editor, draft: { ...editor.draft, content: e.target.value } });
                }}
              />
              <span
                className={`text-right text-caption tabular-nums ${
                  editor.draft.content.length > MAX_MEMORY_CONTENT_CHARS
                    ? "text-[var(--status-danger-text)]"
                    : "text-[var(--text-tertiary)]"
                }`}
              >
                {editor.draft.content.length}/{MAX_MEMORY_CONTENT_CHARS}
              </span>
            </div>

            <div className="flex flex-col gap-1">
              <label htmlFor="memory-type-select" className="text-caption text-[var(--text-secondary)]">
                {t("memoryEditorTypeLabel")}
              </label>
              <Select
                id="memory-type-select"
                variant="inspector"
                disabled={Boolean(state.pending)}
                value={editor.draft.kind}
                options={[
                  { value: "profile", label: t("memoryKindProfile") },
                  { value: "log", label: t("memoryKindLog") },
                ]}
                onValueChange={(nextKind) => {
                  setDuplicate(false);
                  setEditor({
                    ...editor,
                    draft: {
                      ...editor.draft,
                      kind: nextKind === "log" ? "log" : "profile",
                    },
                  });
                }}
              />
            </div>

            <div className="flex flex-col gap-1">
              <label htmlFor="memory-reason-input" className="text-caption text-[var(--text-secondary)]">
                {t("memoryEditorReasonLabel")}
              </label>
              <Input
                id="memory-reason-input"
                maxLength={MAX_MEMORY_REASON_CHARS}
                disabled={Boolean(state.pending)}
                placeholder={t("memoryEditorReasonPlaceholder")}
                value={editor.draft.reason ?? ""}
                onChange={(e) =>
                  setEditor({ ...editor, draft: { ...editor.draft, reason: e.target.value } })
                }
              />
            </div>

            {(editConflict || duplicate || state.error) && (
              <p role="alert" className="text-caption text-[var(--status-danger-text)]">
                {editConflict
                  ? t("memoryEditorConflict")
                  : duplicate
                    ? t("memoryEditorDuplicate")
                    : state.error}
              </p>
            )}
          </div>
        )}
      </Modal>
    </>
  );
}
