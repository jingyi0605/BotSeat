// Right-aligned liquid-glass activity widget mounted directly above the composer's right edge
// for 1:1 robot conversations. Visible ONLY when at least one parallel task or temporary session
// exists; dynamically shows counts and expands upward into a unified activity popover.
import { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Layers,
  MessageSquare,
  MoreHorizontal,
  Pencil,
  RotateCcw,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import {
  Badge,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  Input,
  Modal,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type { BotTaskView, SideChatView } from "../../lib/types";
import {
  filterVisibleParallelTasks,
  getNextParallelTaskExpiryMs,
  isActiveTaskStatus,
  taskStatusLabel,
} from "./TaskDetailDialog";

export interface ComposerSessionBarProps {
  botId: string;
  activeChannelId: string | null;
  primaryDmChannelId: string | null;
  sideChats: SideChatView[];
  tasks: BotTaskView[];
  runningSideChatIds?: ReadonlySet<string> | string[];
  sideChatsUnsupported?: boolean;
  parallelTasksUnsupported?: boolean;
  locale: Locale;
  onSelectPrimaryDm: () => void;
  onSelectSideChat: (channelId: string) => void;
  onSelectTask: (taskId: string) => void;
  onDeleteTask?: (taskId: string) => Promise<void> | void;
  onClearFinishedTasks?: () => Promise<void> | void;
  onRenameSideChat?: (channelId: string, name: string) => Promise<void> | void;
  onCloseSideChat?: (channelId: string) => Promise<void> | void;
  onDeleteSideChat?: (channelId: string) => Promise<void> | void;
}

export function ComposerSessionBar({
  botId,
  activeChannelId,
  primaryDmChannelId,
  sideChats,
  tasks,
  runningSideChatIds,
  sideChatsUnsupported = false,
  parallelTasksUnsupported = false,
  locale,
  onSelectPrimaryDm,
  onSelectSideChat,
  onSelectTask,
  onDeleteTask,
  onClearFinishedTasks,
  onRenameSideChat,
  onCloseSideChat,
  onDeleteSideChat,
}: ComposerSessionBarProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  // Strictly local UI state: collapsed by default, NEVER synced to server `isOpen`.
  const [expanded, setExpanded] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [, setExpiryTick] = useState(0);
  const [renameTarget, setRenameTarget] = useState<SideChatView | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<SideChatView | null>(null);
  const [deleting, setDeleting] = useState(false);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const toggleBtnRef = useRef<HTMLButtonElement | null>(null);

  // Reset local expansion state whenever switching robots.
  useEffect(() => {
    setExpanded(false);
    setHistoryOpen(false);
  }, [botId]);

  // Collapse on click-outside or Escape key (restoring focus on Escape).
  useEffect(() => {
    if (!expanded) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (renameTarget || deleteTarget) return;
      const target = ev.target as HTMLElement | null;
      if (target?.closest("[data-radix-popper-content-wrapper]")) return;
      if (containerRef.current && !containerRef.current.contains(target)) {
        setExpanded(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && !renameTarget && !deleteTarget) {
        setExpanded(false);
        toggleBtnRef.current?.focus();
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [expanded, renameTarget, deleteTarget]);

  const nowMs = Date.now();
  const visibleTasks = parallelTasksUnsupported ? [] : filterVisibleParallelTasks(tasks, nowMs);
  const visibleSideChats = sideChatsUnsupported ? [] : sideChats;
  const nextTaskExpiryMs = getNextParallelTaskExpiryMs(visibleTasks, nowMs);

  const showTasksSegment = visibleTasks.length > 0;
  const showSideChatsSegment = visibleSideChats.length > 0;
  const hasVisibleActivity = showTasksSegment || showSideChatsSegment;

  // Automatically re-evaluate and hide finished tasks as soon as the earliest one crosses 8 hours.
  useEffect(() => {
    if (nextTaskExpiryMs === null) return;
    const delayMs = Math.max(250, nextTaskExpiryMs - Date.now() + 250);
    const timer = window.setTimeout(() => {
      setExpiryTick((tick) => tick + 1);
    }, delayMs);
    return () => window.clearTimeout(timer);
  }, [nextTaskExpiryMs]);

  useEffect(() => {
    if (!hasVisibleActivity && expanded) {
      setExpanded(false);
    }
  }, [hasVisibleActivity, expanded]);

  const activeTasks = visibleTasks.filter((item) => isActiveTaskStatus(item.status));
  const finishedTasks = visibleTasks.filter((item) => !isActiveTaskStatus(item.status));
  const unreadCompletedTasks = finishedTasks.filter((item) => item.hasUnreadResult);
  const waitingApprovalCount = activeTasks.filter(
    (item) => item.status === "waiting_approval",
  ).length;
  const primaryTasks =
    activeTasks.length > 0 ? [...activeTasks, ...unreadCompletedTasks] : visibleTasks;
  const pastTasks =
    activeTasks.length > 0
      ? finishedTasks.filter((item) => !item.hasUnreadResult)
      : [];

  if (!hasVisibleActivity) {
    return null;
  }

  const compactDualMode = showTasksSegment && showSideChatsSegment;
  const taskDisplayCount = activeTasks.length > 0 ? activeTasks.length : visibleTasks.length;
  const canClearFinishedTasks = Boolean(onClearFinishedTasks) && finishedTasks.length > 0;

  const handleClearFinishedTasks = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    void onClearFinishedTasks?.();
    if (activeTasks.length === 0 && visibleSideChats.length === 0) {
      setExpanded(false);
    }
  };
  const runningSideChatSet =
    runningSideChatIds instanceof Set
      ? runningSideChatIds
      : new Set(runningSideChatIds ?? []);
  const runningSideChatCount = visibleSideChats.filter(
    (sc) => sc.activeTaskCount > 0 || runningSideChatSet.has(sc.channelId),
  ).length;
  const hasRunningTasks = activeTasks.length > 0;
  const hasRunningSideChats = runningSideChatCount > 0;
  const hasAnyRunning = hasRunningTasks || hasRunningSideChats;
  const sideChatUnreadTotal = visibleSideChats.reduce((sum, sc) => sum + (sc.unreadCount || 0), 0);
  const isPrimarySelected =
    !activeChannelId ||
    activeChannelId === primaryDmChannelId ||
    !visibleSideChats.some((sc) => sc.channelId === activeChannelId);

  const handleRenameSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!renameTarget || !renameValue.trim() || !onRenameSideChat) return;
    await onRenameSideChat(renameTarget.channelId, renameValue.trim());
    setRenameTarget(null);
    setRenameValue("");
  };

  const handleDeleteConfirm = async () => {
    if (!deleteTarget || deleting || !onDeleteSideChat) return;
    setDeleting(true);
    try {
      await onDeleteSideChat(deleteTarget.channelId);
      setDeleteTarget(null);
    } finally {
      setDeleting(false);
    }
  };

  const renderTaskRow = (item: BotTaskView) => {
    const waiting = item.status === "waiting_approval";
    const running = isActiveTaskStatus(item.status) && !waiting;
    const icon = waiting ? (
      <AlertTriangle size={14} strokeWidth={1.75} />
    ) : item.status === "completed" ? (
      <CheckCircle2 size={14} strokeWidth={1.75} />
    ) : item.status === "failed" || item.status === "cancelled" ? (
      <XCircle size={14} strokeWidth={1.75} />
    ) : (
      <Layers size={14} strokeWidth={1.75} />
    );
    const statusText =
      item.status === "completed" && item.hasUnreadResult
        ? t("taskViewResult")
        : taskStatusLabel(item.status, locale);

    const canDeleteRow = Boolean(onDeleteTask) && !isActiveTaskStatus(item.status);

    return (
      <div
        key={item.id}
        className="group flex items-center gap-0.5"
        data-testid={`composer-task-row-${item.id}`}
      >
        <button
          type="button"
          data-testid={`composer-task-chip-${item.id}`}
          onClick={(e) => {
            e.preventDefault();
            setExpanded(false);
            onSelectTask(item.id);
          }}
          className="min-w-0 flex-1 flex items-center gap-2.5 rounded-[var(--radius-md)] px-2 py-1.5 text-left transition-colors hover:bg-[var(--bg-surface-hover)]"
        >
          <span className="bs-activity-icon" data-tone={waiting ? "warning" : undefined}>
            {icon}
          </span>
          <span className="min-w-0 flex-1 truncate text-body-sm text-[var(--text-primary)]">
            {item.title}
          </span>
          <span
            className={cn(
              "shrink-0 flex items-center gap-1.5 text-caption tabular-nums",
              item.hasUnreadResult ? "text-[var(--accent-text)]" : "text-[var(--text-tertiary)]",
            )}
          >
            {(running || item.hasUnreadResult) && (
              <span
                className="bs-activity-dot"
                data-tone={running ? "live" : "accent"}
                aria-hidden="true"
              />
            )}
            <span>{statusText}</span>
          </span>
        </button>
        {canDeleteRow && (
          <button
            type="button"
            aria-label={t("taskDelete")}
            title={t("taskDelete")}
            data-testid={`composer-task-delete-${item.id}`}
            onClick={(e) => {
              e.preventDefault();
              e.stopPropagation();
              void onDeleteTask?.(item.id);
            }}
            className="size-6 shrink-0 grid place-items-center rounded-[var(--radius-sm)] text-[var(--text-tertiary)] opacity-0 transition-opacity group-hover:opacity-100 focus-visible:opacity-100 hover:bg-[var(--bg-surface-hover)] hover:text-[var(--tone-danger)]"
          >
            <Trash2 size={12} strokeWidth={1.85} />
          </button>
        )}
      </div>
    );
  };

  return (
    <div
      data-testid="composer-session-bar"
      className="relative max-w-[var(--bs-chat-max,760px)] mx-auto pointer-events-none flex justify-end"
    >
      <div ref={containerRef} className="relative pointer-events-auto">
        {/* Upward-expanding unified activity popover aligned to the right edge of the composer */}
        {expanded && (
          <div
            role="dialog"
            aria-label={t("composerActivityToggle")}
            data-testid="composer-activity-popover"
            className="bs-glass-overlay bs-composer-activity-popover absolute bottom-full right-0 mb-2.5 z-[var(--z-popover,50)] w-[312px] max-w-[calc(100vw-2rem)] rounded-[var(--radius-xl)] p-2"
          >
            <div className="max-h-[340px] overflow-y-auto space-y-2.5">
              {/* Parallel Tasks Section */}
              {showTasksSegment && (
                <div className="space-y-1" data-testid="composer-activity-tasks-section">
                  <div className="bs-activity-section-head">
                    <span className="text-micro font-medium text-[var(--text-tertiary)]">
                      {t("inspectorParallelTasksTitle")}
                    </span>
                    <span className="inline-flex items-center gap-1.5">
                      <span className="bs-activity-section-count">{taskDisplayCount}</span>
                      {canClearFinishedTasks && (
                        <button
                          type="button"
                          onClick={handleClearFinishedTasks}
                          aria-label={t("taskClearFinished")}
                          title={t("taskClearFinished")}
                          data-testid="composer-tasks-clear-btn"
                          className="size-5 inline-flex items-center justify-center rounded-[var(--radius-sm)] text-[var(--text-tertiary)] transition-colors hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                        >
                          <X size={12} strokeWidth={2} />
                        </button>
                      )}
                    </span>
                  </div>
                  <div className="space-y-0.5">
                    {primaryTasks.map(renderTaskRow)}
                    {pastTasks.length > 0 && (
                      <div>
                        <button
                          type="button"
                          onClick={(e) => {
                            e.preventDefault();
                            setHistoryOpen((v) => !v);
                          }}
                          className="flex items-center gap-1 px-2 py-1 text-caption text-[var(--text-tertiary)] hover:text-[var(--text-secondary)]"
                          data-testid="composer-activity-history-toggle"
                        >
                          {historyOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                          <span>{tv("taskHistoryToggle", { n: pastTasks.length })}</span>
                        </button>
                        {historyOpen && (
                          <div className="space-y-0.5">{pastTasks.map(renderTaskRow)}</div>
                        )}
                      </div>
                    )}
                  </div>
                </div>
              )}

              {showTasksSegment && showSideChatsSegment && (
                <div className="mx-2 h-px bg-[var(--border-hairline)]" aria-hidden="true" />
              )}

              {/* Temporary Sessions Section */}
              {showSideChatsSegment && (
                <div
                  className="space-y-1"
                  role="listbox"
                  aria-label={t("inspectorSideChatsTitle")}
                  data-testid="composer-activity-side-chats-section"
                >
                  <div className="bs-activity-section-head">
                    <span className="text-micro font-medium text-[var(--text-tertiary)]">
                      {t("inspectorSideChatsTitle")}
                    </span>
                    <span className="bs-activity-section-count">{visibleSideChats.length}</span>
                  </div>
                  <div className="space-y-0.5">
                    <button
                      type="button"
                      role="option"
                      aria-selected={isPrimarySelected}
                      data-testid="composer-side-chat-option-primary"
                      onClick={(e) => {
                        e.preventDefault();
                        setExpanded(false);
                        onSelectPrimaryDm();
                      }}
                      className={cn(
                        "w-full flex items-center gap-2 rounded-[var(--radius-md)] px-2.5 py-1.5 text-left text-body-sm transition-colors hover:bg-[var(--bg-surface-hover)]",
                        isPrimarySelected
                          ? "bg-[var(--bg-surface-active)] font-medium text-[var(--text-primary)]"
                          : "text-[var(--text-secondary)]",
                      )}
                    >
                      <span className="size-4 shrink-0 grid place-items-center text-[var(--accent)]">
                        {isPrimarySelected ? <Check size={14} strokeWidth={2.2} /> : null}
                      </span>
                      <span className="truncate flex-1">{t("sideChatPrimaryDm")}</span>
                    </button>

                    {visibleSideChats.map((sc) => {
                      const selected = activeChannelId === sc.channelId;
                      return (
                        <div
                          key={sc.channelId}
                          className="group flex items-center gap-0.5"
                          data-testid={`composer-side-chat-row-${sc.channelId}`}
                        >
                          <button
                            type="button"
                            role="option"
                            aria-selected={selected}
                            data-testid={`composer-side-chat-option-${sc.channelId}`}
                            onClick={(e) => {
                              e.preventDefault();
                              setExpanded(false);
                              onSelectSideChat(sc.channelId);
                            }}
                            className={cn(
                              "min-w-0 flex-1 flex items-center gap-2 rounded-[var(--radius-md)] px-2.5 py-1.5 text-left text-body-sm transition-colors hover:bg-[var(--bg-surface-hover)]",
                              selected
                                ? "bg-[var(--bg-surface-active)] font-medium text-[var(--text-primary)]"
                                : "text-[var(--text-secondary)]",
                            )}
                          >
                            <span className="size-4 shrink-0 grid place-items-center text-[var(--accent)]">
                              {selected ? <Check size={14} strokeWidth={2.2} /> : null}
                            </span>
                            <span className="min-w-0 flex-1">
                              <span className="block truncate">{sc.name}</span>
                              {!sc.isOpen && (
                                <span className="block truncate text-micro text-[var(--text-tertiary)]">
                                  {t("sideChatClosedBadge")}
                                </span>
                              )}
                            </span>
                            <span className="shrink-0 flex items-center gap-1.5">
                              {(sc.activeTaskCount > 0 || runningSideChatSet.has(sc.channelId)) && (
                                <span
                                  className="bs-activity-dot"
                                  data-tone="live"
                                  title={t("composerActivityRunning")}
                                  aria-hidden="true"
                                />
                              )}
                              {sc.unreadCount > 0 && (
                                <Badge tone="accent" size="sm">
                                  {sc.unreadCount}
                                </Badge>
                              )}
                            </span>
                          </button>

                          {(onRenameSideChat || onCloseSideChat || onDeleteSideChat) && (
                            <DropdownMenu>
                              <DropdownMenuTrigger asChild>
                                <button
                                  type="button"
                                  aria-label={sc.name}
                                  data-testid={`composer-side-chat-menu-${sc.channelId}`}
                                  onClick={(e) => e.stopPropagation()}
                                  className="size-6 shrink-0 grid place-items-center rounded-[var(--radius-sm)] text-[var(--text-tertiary)] opacity-70 hover:opacity-100 hover:bg-[var(--bg-surface-hover)]"
                                >
                                  <MoreHorizontal size={13} />
                                </button>
                              </DropdownMenuTrigger>
                              <DropdownMenuContent align="end" sideOffset={6}>
                                {onRenameSideChat && (
                                  <DropdownMenuItem
                                    icon={<Pencil size={14} />}
                                    onSelect={() => {
                                      setRenameTarget(sc);
                                      setRenameValue(sc.name);
                                    }}
                                  >
                                    {t("sideChatRename")}
                                  </DropdownMenuItem>
                                )}
                                {onCloseSideChat && sc.isOpen ? (
                                  <DropdownMenuItem
                                    icon={<X size={14} />}
                                    onSelect={() => void onCloseSideChat(sc.channelId)}
                                  >
                                    {t("sideChatClose")}
                                  </DropdownMenuItem>
                                ) : !sc.isOpen ? (
                                  <DropdownMenuItem
                                    icon={<RotateCcw size={14} />}
                                    onSelect={() => {
                                      setExpanded(false);
                                      onSelectSideChat(sc.channelId);
                                    }}
                                  >
                                    {t("sideChatReopen")}
                                  </DropdownMenuItem>
                                ) : null}
                                {onDeleteSideChat && (
                                  <>
                                    <DropdownMenuSeparator />
                                    <DropdownMenuItem
                                      danger
                                      icon={<Trash2 size={14} />}
                                      onSelect={() => setDeleteTarget(sc)}
                                    >
                                      {t("sideChatDelete")}
                                    </DropdownMenuItem>
                                  </>
                                )}
                              </DropdownMenuContent>
                            </DropdownMenu>
                          )}
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {/* Compact right-aligned activity capsule: neutral glass, one quiet status dot per segment.
            When both parallel tasks and temporary sessions exist, omit text labels and show only
            icons, status indicators, and counts. */}
        <button
          ref={toggleBtnRef}
          type="button"
          aria-expanded={expanded}
          aria-label={t("composerActivityToggle")}
          data-expanded={expanded ? "true" : undefined}
          data-compact={compactDualMode ? "true" : undefined}
          data-running={hasAnyRunning ? "true" : undefined}
          data-attention={waitingApprovalCount > 0 ? "true" : undefined}
          data-testid="composer-activity-pill"
          onClick={(e) => {
            e.preventDefault();
            setExpanded((v) => !v);
          }}
          className="bs-composer-activity-pill"
        >
          {showTasksSegment && (
            <span
              className="bs-activity-segment"
              data-testid="composer-activity-task-count"
              title={`${t("inspectorParallelTasksTitle")} (${taskDisplayCount})`}
            >
              <span className="bs-activity-icon" data-tone={waitingApprovalCount > 0 ? "warning" : undefined}>
                <Layers size={14} strokeWidth={1.75} />
              </span>
              {!compactDualMode && (
                <span
                  className={cn(
                    "bs-activity-segment-label",
                    (hasRunningTasks || unreadCompletedTasks.length > 0) &&
                      "text-[var(--text-primary)]",
                  )}
                >
                  {t("inspectorParallelTasksTitle")}
                </span>
              )}
              <span
                className="bs-composer-activity-count"
                data-accent={
                  !hasRunningTasks && unreadCompletedTasks.length > 0 ? "true" : undefined
                }
              >
                {hasRunningTasks && (
                  <span
                    className="bs-activity-dot"
                    data-tone={waitingApprovalCount > 0 ? "warning" : "live"}
                    aria-hidden="true"
                  />
                )}
                {taskDisplayCount}
              </span>
            </span>
          )}

          {compactDualMode && <span className="bs-activity-divider" aria-hidden="true" />}

          {showSideChatsSegment && (
            <span
              className="bs-activity-segment"
              data-testid="composer-activity-side-chat-count"
              title={`${t("inspectorSideChatsTitle")} (${visibleSideChats.length})`}
            >
              <span className="bs-activity-icon">
                <MessageSquare size={14} strokeWidth={1.75} />
              </span>
              {!compactDualMode && (
                <span
                  className={cn(
                    "bs-activity-segment-label",
                    (hasRunningSideChats || !isPrimarySelected || sideChatUnreadTotal > 0) &&
                      "text-[var(--text-primary)]",
                  )}
                >
                  {t("inspectorSideChatsTitle")}
                </span>
              )}
              <span
                className="bs-composer-activity-count"
                data-accent={
                  !hasRunningSideChats && (!isPrimarySelected || sideChatUnreadTotal > 0)
                    ? "true"
                    : undefined
                }
              >
                {hasRunningSideChats && (
                  <span className="bs-activity-dot" data-tone="live" aria-hidden="true" />
                )}
                {visibleSideChats.length}
              </span>
            </span>
          )}

          <ChevronUp
            size={13}
            strokeWidth={2}
            className={cn(
              "text-[var(--text-tertiary)] transition-transform duration-200",
              expanded && "rotate-180 text-[var(--text-secondary)]",
            )}
          />
        </button>
      </div>

      {/* Rename Temporary Session Modal */}
      <Modal
        open={Boolean(renameTarget)}
        onOpenChange={(o: boolean) => (!o ? setRenameTarget(null) : undefined)}
        size="sm"
        title={t("sideChatRename")}
        footer={
          <div className="flex justify-end gap-2">
            <Button variant="ghost" size="sm" type="button" onClick={() => setRenameTarget(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              type="submit"
              form="composer-side-chat-rename-form"
              disabled={!renameValue.trim()}
            >
              {t("save")}
            </Button>
          </div>
        }
      >
        <form id="composer-side-chat-rename-form" onSubmit={(e) => void handleRenameSubmit(e)}>
          <Input
            value={renameValue}
            onChange={(e) => setRenameValue(e.target.value)}
            placeholder={t("sideChatRenamePrompt")}
            autoFocus
          />
        </form>
      </Modal>

      {/* Delete Temporary Session Confirmation Modal */}
      <Modal
        open={Boolean(deleteTarget)}
        onOpenChange={(o: boolean) => (!o ? setDeleteTarget(null) : undefined)}
        size="sm"
        title={t("sideChatDeleteConfirmTitle")}
        footer={
          <div className="flex justify-end gap-2">
            <Button variant="ghost" size="sm" type="button" onClick={() => setDeleteTarget(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={deleting}
              onClick={() => void handleDeleteConfirm()}
              data-testid="composer-side-chat-delete-confirm-btn"
            >
              {t("sideChatDelete")}
            </Button>
          </div>
        }
      >
        <p className="text-body-sm text-[var(--text-secondary)] leading-relaxed">
          {t("sideChatDeleteConfirmBody")}
        </p>
      </Modal>
    </div>
  );
}
