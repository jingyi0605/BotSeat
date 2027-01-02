// Targeted Parallel Task detail modal: progress, result preview, explicit share to origin,
// single-task stop, pending approval jump, and independent `task:<taskId>` steering draft.
import { useCallback, useEffect, useState } from "react";
import {
  AlertCircle,
  ArrowUpRight,
  CheckCircle2,
  Clock,
  Send,
  Share2,
  Square,
  XCircle,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Modal,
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
import type { Locale } from "../../lib/theme";
import type { BotTaskDetailView, BotTaskStatus, BotTaskView } from "../../lib/types";

export function taskStatusLabel(status: BotTaskStatus, locale: Locale): string {
  const map: Record<BotTaskStatus, AppMessageKey> = {
    queued: "taskStatusQueued",
    running: "taskStatusRunning",
    waiting_approval: "taskStatusWaitingApproval",
    completed: "taskStatusCompleted",
    failed: "taskStatusFailed",
    cancelled: "taskStatusCancelled",
  };
  return translate(locale, map[status] ?? "taskStatusRunning");
}

export function taskStatusTone(
  status: BotTaskStatus,
): "info" | "warning" | "success" | "danger" | "neutral" {
  switch (status) {
    case "running":
    case "queued":
      return "info";
    case "waiting_approval":
      return "warning";
    case "completed":
      return "success";
    case "failed":
      return "danger";
    default:
      return "neutral";
  }
}

export function isActiveTaskStatus(status: BotTaskStatus): boolean {
  return status === "queued" || status === "running" || status === "waiting_approval";
}

export const PARALLEL_TASK_VISIBLE_WINDOW_MS = 8 * 60 * 60 * 1000;

type ParallelTaskVisibilityFields = Pick<
  BotTaskView,
  "status" | "completedAt" | "updatedAt" | "createdAt"
>;

export function getParallelTaskAnchorMs(task: ParallelTaskVisibilityFields): number | null {
  const raw = task.completedAt ?? task.updatedAt ?? task.createdAt;
  if (!raw) return null;
  const parsed = Date.parse(raw);
  return Number.isNaN(parsed) ? null : parsed;
}

/**
 * Parallel task list visibility rule:
 * - Active tasks (`queued`, `running`, `waiting_approval`) always remain visible.
 * - Finished tasks (`completed`, `failed`, `cancelled`) stay visible only within 8 hours
 *   of their completion/last-update timestamp and auto-hide afterward.
 */
export function isParallelTaskVisibleInList(
  task: ParallelTaskVisibilityFields,
  nowMs: number = Date.now(),
): boolean {
  if (isActiveTaskStatus(task.status)) return true;
  const anchorMs = getParallelTaskAnchorMs(task);
  if (anchorMs === null) return true;
  return nowMs - anchorMs < PARALLEL_TASK_VISIBLE_WINDOW_MS;
}

export function filterVisibleParallelTasks<T extends ParallelTaskVisibilityFields>(
  tasks: readonly T[],
  nowMs: number = Date.now(),
): T[] {
  return tasks.filter((task) => isParallelTaskVisibleInList(task, nowMs));
}

export function getNextParallelTaskExpiryMs(
  tasks: readonly ParallelTaskVisibilityFields[],
  nowMs: number = Date.now(),
): number | null {
  let earliest: number | null = null;
  for (const task of tasks) {
    if (isActiveTaskStatus(task.status)) continue;
    const anchorMs = getParallelTaskAnchorMs(task);
    if (anchorMs === null) continue;
    const expiresAt = anchorMs + PARALLEL_TASK_VISIBLE_WINDOW_MS;
    if (expiresAt > nowMs && (earliest === null || expiresAt < earliest)) {
      earliest = expiresAt;
    }
  }
  return earliest;
}

export interface TaskDetailDialogProps {
  api: WorkspaceApi | null;
  authScope: string;
  botId: string;
  taskId: string | null;
  locale: Locale;
  open: boolean;
  onClose: () => void;
  onTaskMutated?: () => void;
  onJumpToOrigin?: (channelId: string, channelKind?: string | null) => void;
}

export function TaskDetailDialog({
  api,
  authScope,
  botId,
  taskId,
  locale,
  open,
  onClose,
  onTaskMutated,
  onJumpToOrigin,
}: TaskDetailDialogProps) {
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

  const draftKey = resolveTaskDraftKey(taskId);

  const loadDetail = useCallback(async () => {
    if (!api?.getBotTask || !botId || !taskId) return;
    setLoading(true);
    setError(null);
    try {
      const next = await api.getBotTask(botId, taskId);
      setDetail(next);
      if (next.hasUnreadResult && api.markBotTaskViewed) {
        void api
          .markBotTaskViewed(botId, taskId, { generation: next.generation })
          .then((viewed) => {
            setDetail(viewed);
            onTaskMutated?.();
          })
          .catch(() => {});
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : t("error"));
    } finally {
      setLoading(false);
    }
  }, [api, botId, taskId, onTaskMutated, locale]);

  // Restore independent `task:<taskId>` draft whenever the dialog opens for a task.
  useEffect(() => {
    if (!open || !taskId) return;
    setSharedOk(false);
    const saved = readChatDraft(authScope, draftKey);
    setSteerText(saved?.text ?? "");
    void loadDetail();
  }, [open, taskId, authScope, draftKey, loadDetail]);

  const handleSteerChange = (val: string) => {
    setSteerText(val);
    writeChatDraft(authScope, draftKey, { text: val });
  };

  const handleSendSteer = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!api?.sendBotTaskMessage || !detail || !steerText.trim() || sending) return;
    setSending(true);
    setError(null);
    try {
      const clientId = `steer-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const res = await api.sendBotTaskMessage(botId, detail.id, {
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
      void loadDetail();
    } finally {
      setSending(false);
    }
  };

  const handleStop = async () => {
    if (!api?.stopBotTask || !detail || stopping) return;
    setStopping(true);
    setError(null);
    try {
      const res = await api.stopBotTask(botId, detail.id, { generation: detail.generation });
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
      await api.shareBotTaskResult(botId, detail.id, { generation: detail.generation });
      setSharedOk(true);
      onTaskMutated?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : t("error"));
    } finally {
      setSharing(false);
    }
  };

  const canSteer =
    detail !== null && detail.status !== "cancelled";
  const canStop = detail !== null && isActiveTaskStatus(detail.status);
  const canShare =
    detail !== null &&
    (detail.status === "completed" || detail.status === "failed") &&
    Boolean(detail.resultSummary || detail.lastError);

  const originLabel =
    detail?.originChannelKind === "bot_side_chat"
      ? detail.originChannelName || t("inspectorSideChatsTitle")
      : t("taskPrimaryDmLabel");

  return (
    <Modal
      open={open}
      onOpenChange={(next) => (!next ? onClose() : undefined)}
      size="lg"
      title={
        <span className="flex items-center gap-2 pr-4">
          <span className="truncate">{detail?.title ?? t("inspectorParallelTasksTitle")}</span>
          {detail && (
            <Badge tone={taskStatusTone(detail.status)} size="sm">
              {taskStatusLabel(detail.status, locale)}
            </Badge>
          )}
        </span>
      }
      footer={
        <div className="flex w-full flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            {canStop && (
              <Button
                variant="danger"
                size="sm"
                loading={stopping}
                onClick={() => void handleStop()}
                data-testid="task-stop-btn"
              >
                <Square size={12} fill="currentColor" />
                {t("taskStopBtn")}
              </Button>
            )}
            {canShare && (
              <Button
                variant="secondary"
                size="sm"
                loading={sharing}
                disabled={sharedOk}
                onClick={() => void handleShare()}
                data-testid="task-share-btn"
              >
                <Share2 size={13} />
                {sharedOk ? t("taskSharedToOrigin") : t("taskShareToOrigin")}
              </Button>
            )}
          </div>
          <Button variant="ghost" size="sm" onClick={onClose}>
            {t("close")}
          </Button>
        </div>
      }
    >
      <div className="space-y-3.5 max-h-[65vh] overflow-y-auto" data-testid="task-detail-dialog">
          {error && (
            <Banner tone="danger" icon={<AlertCircle size={15} />}>
              {error}
            </Banner>
          )}

          {loading && !detail ? (
            <div className="flex justify-center py-8 text-[var(--text-tertiary)]">
              <Spinner size={18} />
            </div>
          ) : detail ? (
            <>
              <div className="flex flex-wrap items-center justify-between gap-2 text-caption text-[var(--text-tertiary)]">
                <span>
                  {t("taskOriginLabel")}:{" "}
                  <strong className="font-medium text-[var(--text-secondary)]">
                    {originLabel}
                  </strong>
                </span>
                {onJumpToOrigin && (
                  <button
                    type="button"
                    className="inline-flex items-center gap-1 text-[var(--accent)] hover:underline"
                    onClick={() => {
                      onJumpToOrigin(detail.originChannelId, detail.originChannelKind);
                      onClose();
                    }}
                  >
                    {detail.pendingApprovalId ? t("taskJumpApproval") : originLabel}
                    <ArrowUpRight size={13} />
                  </button>
                )}
              </div>

              {detail.resultSummary && (
                <div
                  className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 space-y-1"
                  data-testid="task-detail-result"
                >
                  <div className="flex items-center gap-1.5 text-caption font-medium text-[var(--text-secondary)]">
                    <CheckCircle2 size={13} className="text-[var(--tone-success)]" />
                    {t("taskResultTitle")}
                  </div>
                  <p className="whitespace-pre-wrap text-body-sm text-[var(--text-primary)] leading-relaxed">
                    {detail.resultSummary}
                  </p>
                </div>
              )}

              {detail.lastError && (
                <div
                  className="rounded-[var(--radius-md)] border border-[var(--tone-danger-border,var(--border-hairline))] bg-[var(--bg-surface-subtle)] p-3 space-y-1"
                  data-testid="task-detail-error"
                >
                  <div className="flex items-center gap-1.5 text-caption font-medium text-[var(--tone-danger)]">
                    <XCircle size={13} />
                    {t("taskErrorTitle")}
                  </div>
                  <p className="whitespace-pre-wrap text-body-sm text-[var(--text-primary)]">
                    {detail.lastError}
                  </p>
                </div>
              )}

              {detail.messages.length > 0 && (
                <div className="space-y-1.5" data-testid="task-detail-messages">
                  <div className="text-caption font-medium text-[var(--text-secondary)]">
                    {t("taskInstructionsTitle")}
                  </div>
                  <ul className="space-y-1.5">
                    {detail.messages.map((m) => (
                      <li
                        key={m.id}
                        className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] px-2.5 py-1.5 text-body-sm"
                      >
                        <div className="flex items-center justify-between gap-2 text-micro text-[var(--text-tertiary)]">
                          <span className="inline-flex items-center gap-1">
                            <Clock size={11} />
                            #{m.sequence}
                          </span>
                          <Badge tone={m.consumedAt ? "success" : "info"} size="sm">
                            {m.consumedAt ? t("taskMsgConsumed") : t("taskMsgQueued")}
                          </Badge>
                        </div>
                        <p className="mt-1 whitespace-pre-wrap text-[var(--text-primary)]">
                          {m.content}
                        </p>
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              {canSteer && (
                <form
                  onSubmit={(e) => void handleSendSteer(e)}
                  className="space-y-2 pt-1"
                  data-testid="task-steer-form"
                >
                  <label
                    htmlFor={`task-steer-input-${detail.id}`}
                    className="block text-caption font-medium text-[var(--text-secondary)]"
                  >
                    {tv("taskSteerLabel", { title: detail.title })}
                  </label>
                  <div className="flex items-end gap-2">
                    <textarea
                      id={`task-steer-input-${detail.id}`}
                      data-testid="task-steer-input"
                      rows={2}
                      value={steerText}
                      onChange={(e) => handleSteerChange(e.target.value)}
                      placeholder={t("taskSteerPlaceholder")}
                      className="flex-1 resize-none rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-3 py-2 text-body-sm text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] focus:border-[var(--accent)] focus:outline-none"
                    />
                    <Button
                      type="submit"
                      variant="primary"
                      size="sm"
                      loading={sending}
                      disabled={!steerText.trim()}
                      data-testid="task-steer-submit"
                    >
                      <Send size={13} />
                      {detail.status === "completed" || detail.status === "failed"
                        ? t("taskResumeSend")
                        : t("taskSteerSend")}
                    </Button>
                  </div>
                </form>
              )}
            </>
          ) : null}
      </div>
    </Modal>
  );
}
