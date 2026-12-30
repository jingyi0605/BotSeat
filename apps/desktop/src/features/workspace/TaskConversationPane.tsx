// Side-by-side Parallel Task execution conversation pane.
// Mirrors the Temporary Session split-pane layout and Liquid Glass chrome
// (`.bs-side-chat-pane`, `.bs-side-chat-header`, `.bs-transcript`, `.bs-composer-glass`),
// displaying the robot's real task prompt, execution steps, steering messages, and result,
// with an isolated `task:<taskId>` composer for targeted follow-ups or resume.
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import {
  AlertCircle,
  ArrowLeft,
  ArrowUp,
  ArrowUpRight,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Layers,
  MoreHorizontal,
  Share2,
  Square,
  Trash2,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import {
  Banner,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  Spinner,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  clearChatDraft,
  readChatDraft,
  resolveTaskDraftKey,
  writeChatDraft,
} from "../../lib/chat-drafts";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  BotTaskDetailView,
  BotTaskRunStep,
  BotTaskView,
} from "../../lib/types";
import { isActiveTaskStatus, taskStatusLabel } from "./TaskDetailDialog";

export interface TaskConversationPaneProps {
  api: WorkspaceApi | null;
  authScope: string;
  bot: BotSummary;
  taskId: string;
  taskSummary?: BotTaskView | null;
  locale: Locale;
  isWideViewport: boolean;
  desktopHost?: boolean;
  sidebarCollapsed?: boolean;
  refreshSeq?: number;
  aboveComposerBar?: ReactNode;
  onClose: () => void;
  onReturnPrimary?: () => void;
  onDelete?: () => Promise<void> | void;
  onTaskMutated?: () => void;
  onJumpToOrigin?: (channelId: string, channelKind?: string | null) => void;
  renderRichContent?: (
    content: string,
    compact?: boolean,
    options?: { richBlocks?: boolean; streaming?: boolean },
  ) => ReactNode;
}

function summarizeVisibleSteps(steps: BotTaskRunStep[] | undefined): BotTaskRunStep[] {
  if (!steps || steps.length === 0) return [];
  return steps.filter(
    (s) =>
      s.kind !== "user_message" &&
      s.kind !== "system_reminder" &&
      s.kind !== "agent_message" &&
      (s.title.trim().length > 0 || (s.detail && s.detail.trim().length > 0)),
  );
}

export function TaskConversationPane({
  api,
  authScope,
  bot,
  taskId,
  taskSummary = null,
  locale,
  isWideViewport,
  desktopHost = false,
  sidebarCollapsed = false,
  refreshSeq = 0,
  aboveComposerBar,
  onClose,
  onReturnPrimary,
  onDelete,
  onTaskMutated,
  onJumpToOrigin,
  renderRichContent,
}: TaskConversationPaneProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [detail, setDetail] = useState<BotTaskDetailView | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [steerText, setSteerText] = useState("");
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [sharing, setSharing] = useState(false);
  const [sharedOk, setSharedOk] = useState(false);
  const [stepsExpanded, setStepsExpanded] = useState(false);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const onTaskMutatedRef = useRef(onTaskMutated);
  onTaskMutatedRef.current = onTaskMutated;
  const requestSeqRef = useRef(0);
  const draftKey = resolveTaskDraftKey(taskId);

  const loadDetail = useCallback(
    async (silent = false) => {
      if (!api?.getBotTask || !bot.id || !taskId) return;
      const reqSeq = ++requestSeqRef.current;
      if (!silent) {
        setLoading(true);
        setError(null);
      }
      try {
        const next = await api.getBotTask(bot.id, taskId);
        if (reqSeq !== requestSeqRef.current) return;
        setDetail(next);
        if (next.hasUnreadResult && api.markBotTaskViewed) {
          void api
            .markBotTaskViewed(bot.id, taskId, { generation: next.generation })
            .then((viewed) => {
              if (reqSeq !== requestSeqRef.current) return;
              setDetail(viewed);
              onTaskMutatedRef.current?.();
            })
            .catch(() => {});
        }
      } catch (err) {
        if (reqSeq !== requestSeqRef.current) return;
        if (!silent) {
          setError(err instanceof Error ? err.message : translate(locale, "error"));
        }
      } finally {
        if (!silent && reqSeq === requestSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [api, bot.id, taskId, locale],
  );

  // Restore independent `task:<taskId>` draft, collapse steps, and load once per task switch.
  // Keeping `loadDetail` independent of parent inline callbacks prevents re-render wipe/flicker.
  useEffect(() => {
    setSharedOk(false);
    setStepsExpanded(false);
    setDetail(null);
    const saved = readChatDraft(authScope, draftKey);
    setSteerText(saved?.text ?? "");
    void loadDetail(false);
  }, [taskId, authScope, draftKey, loadDetail]);

  // Refresh silently on live task SSE updates (`refreshSeq`) without wiping current content.
  const prevRefreshSeqRef = useRef(refreshSeq);
  useEffect(() => {
    if (refreshSeq === prevRefreshSeqRef.current) return;
    prevRefreshSeqRef.current = refreshSeq;
    void loadDetail(true);
  }, [refreshSeq, loadDetail]);

  // Light 2s live polling while the task is actively running so execution steps stream in.
  const activeStatus = detail?.status ?? taskSummary?.status ?? "running";
  const isActive = isActiveTaskStatus(activeStatus);
  useEffect(() => {
    if (!isActive || !api?.getBotTask) return;
    const timer = window.setInterval(() => {
      void loadDetail(true);
    }, 2000);
    return () => window.clearInterval(timer);
  }, [isActive, api, loadDetail]);

  // Auto-scroll to latest item when steps/messages/result arrive.
  const visibleSteps = useMemo(() => summarizeVisibleSteps(detail?.steps), [detail?.steps]);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [
    detail?.id,
    detail?.status,
    detail?.messages.length,
    visibleSteps.length,
    detail?.resultText,
    detail?.resultSummary,
    detail?.lastError,
  ]);

  const handleSteerChange = (val: string) => {
    setSteerText(val);
    writeChatDraft(authScope, draftKey, { text: val });
  };

  const handleSendSteer = async (e?: React.FormEvent) => {
    e?.preventDefault();
    if (!api?.sendBotTaskMessage || !detail || !steerText.trim() || sending) return;
    setSending(true);
    setError(null);
    try {
      const clientId = `steer-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const res = await api.sendBotTaskMessage(bot.id, detail.id, {
        content: steerText.trim(),
        clientId,
        generation: detail.generation,
      });
      setDetail(res.task);
      setSteerText("");
      clearChatDraft(authScope, draftKey);
      onTaskMutated?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : t("error"));
      void loadDetail(true);
    } finally {
      setSending(false);
    }
  };

  const handleTextareaKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void handleSendSteer();
    }
  };

  const handleStop = async () => {
    if (!api?.stopBotTask || !detail || stopping) return;
    setStopping(true);
    setError(null);
    try {
      const res = await api.stopBotTask(bot.id, detail.id, { generation: detail.generation });
      setDetail(res.task);
      onTaskMutated?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : t("error"));
    } finally {
      setStopping(false);
    }
  };

  const handleShare = async () => {
    if (!api?.shareBotTaskResult || !detail || sharing) return;
    setSharing(true);
    setError(null);
    try {
      await api.shareBotTaskResult(bot.id, detail.id, { generation: detail.generation });
      setSharedOk(true);
      onTaskMutated?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : t("error"));
    } finally {
      setSharing(false);
    }
  };

  const displayTitle = detail?.title ?? taskSummary?.title ?? t("inspectorParallelTasksTitle");
  const displayStatus = detail?.status ?? taskSummary?.status ?? "running";
  const waitingApproval = displayStatus === "waiting_approval";
  const canSteer = displayStatus !== "cancelled";
  const canStop = detail !== null && isActiveTaskStatus(detail.status);
  const finalResultBody = detail?.resultText?.trim() || detail?.resultSummary?.trim() || null;
  const canShare =
    detail !== null &&
    (detail.status === "completed" || detail.status === "failed") &&
    Boolean(finalResultBody || detail.lastError);

  const originLabel =
    detail?.originChannelKind === "bot_side_chat"
      ? detail.originChannelName || t("inspectorSideChatsTitle")
      : t("taskPrimaryDmLabel");

  return (
    <div
      className="bs-side-chat-pane flex flex-1 min-w-0 min-h-0 flex-col relative"
      data-testid="task-conversation-pane"
    >
      {/* Floating Liquid Glass header bar identical to Temporary Session pane */}
      <div
        data-testid="task-pane-header"
        data-desktop-host={desktopHost ? "true" : undefined}
        data-sidebar-collapsed={sidebarCollapsed ? "true" : "false"}
        className="bs-side-chat-header"
      >
        {!isWideViewport && (
          <button
            type="button"
            onClick={() => (onReturnPrimary ? onReturnPrimary() : onClose())}
            data-testid="task-pane-return-primary-btn"
            className="bs-side-chat-back-pill bs-glass-capsule"
          >
            <ArrowLeft size={14} strokeWidth={1.9} />
            <span>{t("sideChatReturnPrimary")}</span>
          </button>
        )}

        <div
          className="bs-side-chat-title-pill bs-glass-capsule"
          title={`${displayTitle} · ${taskStatusLabel(displayStatus, locale)}`}
        >
          <span className="bs-side-chat-title-badge" aria-hidden="true">
            <Layers size={13} strokeWidth={1.9} />
          </span>
          <span className="min-w-0 truncate text-body-sm font-medium text-[var(--text-primary)]">
            {displayTitle}
          </span>
          <span className="shrink-0 inline-flex items-center gap-1.5 text-micro text-[var(--text-tertiary)] pl-0.5">
            {isActiveTaskStatus(displayStatus) && (
              <span
                className="bs-activity-dot"
                data-tone={waitingApproval ? "warning" : "live"}
                aria-hidden="true"
              />
            )}
            <span>{taskStatusLabel(displayStatus, locale)}</span>
          </span>
        </div>

        <div className="bs-side-chat-actions-pill bs-glass-capsule">
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button
                type="button"
                aria-label={displayTitle}
                title={displayTitle}
                data-testid="task-pane-menu-btn"
                className="bs-side-chat-action-btn"
              >
                <MoreHorizontal size={15} strokeWidth={1.85} />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" sideOffset={8}>
              {canShare && (
                <DropdownMenuItem
                  icon={<Share2 size={14} />}
                  disabled={sharing || sharedOk}
                  onSelect={() => void handleShare()}
                  data-testid="task-share-btn"
                >
                  {sharedOk ? t("taskSharedToOrigin") : t("taskShareToOrigin")}
                </DropdownMenuItem>
              )}
              {detail && onJumpToOrigin && (
                <DropdownMenuItem
                  icon={<ArrowUpRight size={14} />}
                  onSelect={() => {
                    onJumpToOrigin(detail.originChannelId, detail.originChannelKind);
                    onClose();
                  }}
                >
                  {detail.pendingApprovalId ? t("taskJumpApproval") : originLabel}
                </DropdownMenuItem>
              )}
              {canStop && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    danger
                    icon={<Square size={13} fill="currentColor" />}
                    disabled={stopping}
                    onSelect={() => void handleStop()}
                    data-testid="task-stop-btn"
                  >
                    {t("taskStopBtn")}
                  </DropdownMenuItem>
                </>
              )}
              {onDelete && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    danger
                    icon={<Trash2 size={14} />}
                    onSelect={() => {
                      void onDelete();
                    }}
                    data-testid="task-delete-btn"
                  >
                    {t("taskDelete")}
                  </DropdownMenuItem>
                </>
              )}
              <DropdownMenuSeparator />
              <DropdownMenuItem icon={<X size={14} />} onSelect={onClose}>
                {t("close")}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>

          <span className="h-3.5 w-px bg-[var(--border-hairline)]" aria-hidden="true" />

          <button
            type="button"
            aria-label={t("close")}
            title={t("close")}
            onClick={onClose}
            data-testid="task-pane-close-btn"
            className="bs-side-chat-action-btn"
          >
            <X size={15} strokeWidth={1.85} />
          </button>
        </div>
      </div>

      {/* Scrollable conversation transcript */}
      <div
        ref={scrollRef}
        data-testid="task-detail-dialog"
        className="flex-1 min-h-0 overflow-y-auto px-5 pt-16 pb-36 bs-scroll-fade-top"
      >
        <div className="max-w-[var(--bs-chat-max,760px)] mx-auto space-y-5">
          {error && (
            <Banner tone="danger" icon={<AlertCircle size={15} />}>
              {error}
            </Banner>
          )}

          {loading && !detail ? (
            <div className="flex justify-center py-12 text-[var(--text-tertiary)]">
              <Spinner size={18} />
            </div>
          ) : detail ? (
            <>
              {/* Subtle origin context line */}
              <div className="flex flex-wrap items-center justify-center gap-2 text-caption text-[var(--text-tertiary)]">
                <span>
                  {t("taskOriginLabel")}: {originLabel}
                </span>
                {onJumpToOrigin && detail.pendingApprovalId && (
                  <button
                    type="button"
                    className="inline-flex items-center gap-1 font-medium text-[var(--accent)] hover:underline"
                    onClick={() => {
                      onJumpToOrigin(detail.originChannelId, detail.originChannelKind);
                      onClose();
                    }}
                  >
                    <span>{t("taskJumpApproval")}</span>
                    <ArrowUpRight size={13} />
                  </button>
                )}
              </div>

              {/* Initial user assignment bubble */}
              {detail.prompt && (
                <div className="flex justify-end" data-testid="task-initial-prompt">
                  <div className="max-w-[min(82%,560px)]">
                    <div className="bs-message-bubble" data-role="user">
                      <p className="whitespace-pre-wrap">{detail.prompt}</p>
                    </div>
                  </div>
                </div>
              )}

              {/* Execution steps timeline (tool calls & milestones) */}
              {visibleSteps.length > 0 && (
                <div
                  className="flex items-start gap-2.5"
                  data-testid="task-execution-steps"
                >
                  <span className="mt-0.5 shrink-0">
                    <BotAvatar
                      icon={bot.icon}
                      color={bot.color}
                      avatarUrl={bot.avatarUrl}
                      fallbackName={bot.name}
                      size={24}
                    />
                  </span>
                  <div className="min-w-0 flex-1 rounded-[var(--radius-lg)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/60 px-3 py-2">
                    <button
                      type="button"
                      aria-expanded={stepsExpanded}
                      data-testid="task-execution-steps-toggle"
                      onClick={() => setStepsExpanded((v) => !v)}
                      className="flex w-full items-center justify-between gap-2 text-caption font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                    >
                      <span className="inline-flex items-center gap-1.5">
                        <Wrench size={12} strokeWidth={1.75} className="text-[var(--text-tertiary)]" />
                        <span>{t("taskExecutionSteps")}</span>
                        <span className="text-[var(--text-tertiary)] font-normal">
                          · {tv("taskStepCount", { n: visibleSteps.length })}
                        </span>
                      </span>
                      {stepsExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    </button>
                    {stepsExpanded && (
                      <ul className="mt-2 space-y-1.5 border-t border-[var(--border-hairline)] pt-2">
                        {visibleSteps.map((step) => {
                          const stepRunning = step.status === "running" || step.status === "pending";
                          const stepFailed = step.status === "failed" || step.status === "error";
                          return (
                            <li
                              key={step.id}
                              className="flex items-start gap-2 text-caption"
                            >
                              <span className="mt-0.5 shrink-0">
                                {stepRunning ? (
                                  <span
                                    className="bs-activity-dot"
                                    data-tone="live"
                                    aria-hidden="true"
                                  />
                                ) : stepFailed ? (
                                  <XCircle size={13} className="text-[var(--tone-danger)]" />
                                ) : (
                                  <CheckCircle2 size={13} className="text-[var(--text-tertiary)]" />
                                )}
                              </span>
                              <div className="min-w-0 flex-1">
                                <div className="font-medium text-[var(--text-secondary)] truncate">
                                  {step.title}
                                </div>
                                {step.detail && (
                                  <div className="mt-0.5 whitespace-pre-wrap break-words text-micro text-[var(--text-tertiary)] line-clamp-3">
                                    {step.detail}
                                  </div>
                                )}
                              </div>
                            </li>
                          );
                        })}
                      </ul>
                    )}
                  </div>
                </div>
              )}

              {/* Follow-up steering / resume instructions sent to this task */}
              {detail.messages.length > 0 && (
                <div className="space-y-3" data-testid="task-detail-messages">
                  {detail.messages.map((m) => (
                    <div key={m.id} className="flex flex-col items-end gap-1">
                      <div className="max-w-[min(82%,560px)]">
                        <div className="bs-message-bubble" data-role="user">
                          <p className="whitespace-pre-wrap">{m.content}</p>
                        </div>
                      </div>
                      <span className="inline-flex items-center gap-1.5 text-micro text-[var(--text-tertiary)] pr-1">
                        <Clock size={10} />
                        <span>{m.consumedAt ? t("taskMsgConsumed") : t("taskMsgQueued")}</span>
                      </span>
                    </div>
                  ))}
                </div>
              )}

              {/* Bot final output bubble */}
              {finalResultBody && (
                <div className="flex items-start gap-2.5" data-testid="task-detail-result">
                  <span className="mt-0.5 shrink-0">
                    <BotAvatar
                      icon={bot.icon}
                      color={bot.color}
                      avatarUrl={bot.avatarUrl}
                      fallbackName={bot.name}
                      size={24}
                    />
                  </span>
                  <div className="min-w-0 flex-1 space-y-2">
                    <div className="bs-message-bubble" data-role="assistant">
                      {renderRichContent ? (
                        renderRichContent(finalResultBody, false, {
                          richBlocks: true,
                          streaming: false,
                        })
                      ) : (
                        <p className="whitespace-pre-wrap">{finalResultBody}</p>
                      )}
                    </div>
                    {canShare && (
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          disabled={sharing || sharedOk}
                          onClick={() => void handleShare()}
                          data-testid="task-share-inline-btn"
                          className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2.5 py-1 text-caption text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] disabled:opacity-60"
                        >
                          <Share2 size={12} />
                          <span>
                            {sharedOk ? t("taskSharedToOrigin") : t("taskShareToOrigin")}
                          </span>
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              )}

              {/* Failure notice */}
              {detail.lastError && (
                <div className="flex items-start gap-2.5" data-testid="task-detail-error">
                  <span className="mt-0.5 shrink-0">
                    <BotAvatar
                      icon={bot.icon}
                      color={bot.color}
                      avatarUrl={bot.avatarUrl}
                      fallbackName={bot.name}
                      size={24}
                    />
                  </span>
                  <div className="min-w-0 flex-1 rounded-[var(--radius-lg)] border border-[var(--status-danger-border,var(--border-hairline))] bg-[var(--status-danger-bg,var(--bg-surface-subtle))] px-3 py-2.5 space-y-1">
                    <div className="flex items-center gap-1.5 text-caption font-medium text-[var(--tone-danger)]">
                      <XCircle size={13} />
                      <span>{t("taskErrorTitle")}</span>
                    </div>
                    <p className="whitespace-pre-wrap text-body-sm text-[var(--text-primary)]">
                      {detail.lastError}
                    </p>
                  </div>
                </div>
              )}

              {/* Live running / waiting status indicator */}
              {isActiveTaskStatus(detail.status) && (
                <div className="flex items-center gap-2.5 pt-1">
                  <span className="shrink-0">
                    <BotAvatar
                      icon={bot.icon}
                      color={bot.color}
                      avatarUrl={bot.avatarUrl}
                      fallbackName={bot.name}
                      size={24}
                    />
                  </span>
                  <div className="inline-flex items-center gap-2 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/70 px-3 py-1 text-caption text-[var(--text-secondary)]">
                    <span
                      className="bs-activity-dot"
                      data-tone={waitingApproval ? "warning" : "live"}
                      aria-hidden="true"
                    />
                    <span>
                      {waitingApproval ? t("taskWaitingApprovalHint") : t("taskRunningHint")}
                    </span>
                    {canStop && (
                      <button
                        type="button"
                        disabled={stopping}
                        onClick={() => void handleStop()}
                        data-testid="task-stop-inline-btn"
                        className="ml-1 inline-flex items-center gap-1 text-caption font-medium text-[var(--tone-danger)] hover:underline disabled:opacity-50"
                      >
                        <Square size={10} fill="currentColor" />
                        <span>{t("taskStopBtn")}</span>
                      </button>
                    )}
                  </div>
                </div>
              )}

              {/* Fallback when a brand-new task has no prompt/steps/result yet */}
              {!detail.prompt &&
                visibleSteps.length === 0 &&
                detail.messages.length === 0 &&
                !finalResultBody &&
                !detail.lastError && (
                  <div className="py-12 text-center text-body-sm text-[var(--text-tertiary)]">
                    {t("taskEmptyTranscript")}
                  </div>
                )}
            </>
          ) : null}
        </div>
      </div>

      {/* Floating Liquid Glass Composer identical to ChatView & Temporary Session */}
      {canSteer && (
        <form
          onSubmit={(e) => void handleSendSteer(e)}
          className="bs-chat-composer-dock space-y-2"
          data-testid="task-steer-form"
        >
          {aboveComposerBar}
          <div className="max-w-[var(--bs-chat-max,760px)] mx-auto bs-composer-glass px-3.5 py-2">
            <div className="flex items-end gap-2">
              <textarea
                ref={textareaRef}
                id={`task-steer-input-${taskId}`}
                data-testid="task-steer-input"
                rows={1}
                value={steerText}
                onChange={(e) => handleSteerChange(e.target.value)}
                onKeyDown={handleTextareaKeyDown}
                placeholder={t("taskSteerPlaceholder")}
                className="bs-composer-textarea flex-1 min-w-0 text-body text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none"
              />
              {!steerText.trim() && canStop ? (
                <IconButton
                  type="button"
                  label={t("taskStopBtn")}
                  size="sm"
                  disabled={stopping}
                  data-testid="task-composer-stop-btn"
                  onClick={() => void handleStop()}
                >
                  <Square size={14} fill="currentColor" />
                </IconButton>
              ) : (
                <IconButton
                  type="submit"
                  label={
                    displayStatus === "completed" || displayStatus === "failed"
                      ? t("taskResumeSend")
                      : t("taskSteerSend")
                  }
                  size="sm"
                  disabled={!detail || !steerText.trim() || sending}
                  data-testid="task-steer-submit"
                  className={cn(
                    detail &&
                      steerText.trim() &&
                      "bg-[var(--accent)] text-white hover:bg-[var(--accent-hover,var(--accent))]",
                  )}
                >
                  <ArrowUp size={16} strokeWidth={2} />
                </IconButton>
              )}
            </div>
          </div>
        </form>
      )}
    </div>
  );
}
