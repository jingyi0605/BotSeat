// Bot activity log for the inspector "Activity" tab: the bot's recent runs, each expandable into
// its ordered tool-call steps (input, output, errors), refreshed live while a run is in flight.
// Projects each run into ordered tool operations with merged thinking steps and default selection
// priority (failed > running > last), rendered with BotSeat tokens in a narrow-panel timeline.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  ChevronRight,
  CircleAlert,
  CircleSlash,
  Clock3,
  Copy,
} from "lucide-react";
import { Modal } from "../../components/ui/Dialog";
import { Spinner } from "../../components/ui/Spinner";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type {
  ActivityLogOp,
  ActivityLogTask,
  ActivityLogTaskDetail,
  ActivityPendingApproval,
  BotSummary,
  InspectorTarget,
} from "../../lib/types";

/** Last chat focus request already shown, shared across remounts of the log. */
let handledFocusSeq = 0;
let focusSeqCounter = 0;

/** Monotonic id for a "show this run" request; lives beside `handledFocusSeq` so they never diverge. */
export function nextActivityFocusSeq(): number {
  focusSeqCounter += 1;
  return focusSeqCounter;
}

const LIVE_POLL_MS = 1500;
const IDLE_POLL_MS = 6000;
const MAX_TASKS = 30;

type Translate = (
  key: AppMessageKey,
  vars?: Record<string, string | number>,
) => string;

const isLive = (status: string) => status === "running" || status === "queued";

function statusKey(status: string): AppMessageKey {
  switch (status) {
    case "running":
      return "alogStatusRunning";
    case "queued":
      return "alogStatusQueued";
    case "failed":
      return "alogStatusFailed";
    case "cancelled":
      return "alogStatusCancelled";
    case "interrupted":
      return "alogStatusInterrupted";
    default:
      return "alogStatusCompleted";
  }
}

function originKey(origin: string): AppMessageKey {
  switch (origin) {
    case "user":
      return "alogOriginUser";
    case "group":
      return "alogOriginGroup";
    case "greeting":
      return "alogOriginGreeting";
    case "a2a":
      return "alogOriginA2a";
    case "routine":
      return "alogOriginRoutine";
    case "automation":
      return "alogOriginAutomation";
    case "curation":
      return "alogOriginCuration";
    case "voice_digest_silent":
      return "alogOriginVoice";
    case "subagent":
      return "alogOriginSubagent";
    default:
      return "alogOriginOther";
  }
}

/** Human label for a step; unknown tools fall back to their raw name. */
export function opLabelKey(
  op: Pick<ActivityLogOp, "kind" | "toolName">,
): AppMessageKey | null {
  switch (op.kind) {
    case "reasoning":
      return "alogOpThinking";
    case "agent_message":
      return "alogOpReply";
    case "command":
      return "alogOpCommand";
    case "file_change":
      return "alogOpFileChange";
    case "compaction":
      return "alogOpCompaction";
    case "error":
      return "alogOpError";
    default:
      break;
  }
  const tool = op.toolName ?? "";
  if (/^(WebSearch|web_search)$/.test(tool)) return "alogOpWebSearch";
  if (/^(WebFetch|web_fetch)$/.test(tool)) return "alogOpWebFetch";
  if (/^(read|Read|ReadFile|BoxRead)$/.test(tool)) return "alogOpReadFile";
  if (/^(write|edit|Write|Edit|BoxWrite|BoxEdit)$/.test(tool))
    return "alogOpWriteFile";
  if (/^(Shell|ExternalShell|bash|BoxShell)$/.test(tool))
    return "alogOpCommand";
  if (tool === "SendToUser") return "alogOpSendToUser";
  if (tool === "SendToAgent") return "alogOpSendToAgent";
  if (tool === "CreateAgent") return "alogOpCreateAgent";
  if (tool === "UpdateAgent" || tool === "UpdateProfile")
    return "alogOpUpdateAgent";
  if (tool === "ListAgents") return "alogOpListAgents";
  if (tool === "GetTokenUsage") return "alogOpTokenUsage";
  if (tool === "DiscoverTools" || tool === "discover_tools")
    return "alogOpDiscoverTools";
  if (tool === "CreateChannel") return "alogOpCreateChannel";
  if (/Memory|memory_/.test(tool)) return "alogOpMemory";
  if (/Todo/.test(tool)) return "alogOpTodo";
  if (tool === "Task") return "alogOpTask";
  if (tool === "SendIMessage") return "alogOpSendToUser";
  if (/IMessage|ChatItems|FindContacts/.test(tool)) return "alogOpReadFile";
  if (/screen/i.test(tool)) return "alogOpScreen";
  return null;
}

/** Select the default step to focus: failed first, then running, otherwise the last step. */
export function defaultOpId(ops: readonly ActivityLogOp[]): string | null {
  if (ops.length === 0) return null;
  const failed = ops.find(
    (op) => op.status === "failed" || op.kind === "error",
  );
  if (failed) return failed.id;
  const running = ops.find((op) => isLive(op.status));
  if (running) return running.id;
  return ops[ops.length - 1]!.id;
}

function secondsBetween(fromIso: string, toMs: number): number {
  const from = Date.parse(fromIso);
  return Number.isFinite(from)
    ? Math.max(0, Math.round((toMs - from) / 1000))
    : 0;
}

/** `8s`, `2m 05s`, `1h 3m`. */
export function formatDuration(totalSeconds: number): string {
  const s = Math.max(0, Math.floor(totalSeconds));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

function clockTime(iso: string, locale: Locale): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const sameDay = d.toDateString() === new Date().toDateString();
  const time = d.toLocaleTimeString(locale, {
    hour: "2-digit",
    minute: "2-digit",
  });
  return sameDay
    ? time
    : `${d.toLocaleDateString(locale, { month: "short", day: "numeric" })} ${time}`;
}

function StatusGlyph({ status, kind }: { status: string; kind?: string }) {
  if (isLive(status)) {
    return status === "queued" ? (
      <Clock3 className="bs-alog-glyph" data-tone="muted" strokeWidth={1.9} />
    ) : (
      <Spinner size={14} className="bs-alog-glyph" />
    );
  }
  if (status === "failed" || kind === "error") {
    return (
      <CircleAlert
        className="bs-alog-glyph"
        data-tone="danger"
        strokeWidth={1.9}
      />
    );
  }
  if (status === "cancelled" || status === "interrupted") {
    return (
      <CircleSlash
        className="bs-alog-glyph"
        data-tone="muted"
        strokeWidth={1.9}
      />
    );
  }
  return (
    <Check className="bs-alog-glyph" data-tone="success" strokeWidth={2.2} />
  );
}

function CodeBlock({
  label,
  text,
  truncated,
  tone,
  t,
}: {
  label: string;
  text: string;
  truncated?: boolean;
  tone?: "danger";
  t: Translate;
}) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="bs-alog-code" data-tone={tone}>
      <div className="bs-alog-code-head">
        <span>{label}</span>
        <button
          type="button"
          className="bs-alog-copy"
          aria-label={t("alogCopy")}
          onClick={() => {
            void navigator.clipboard
              ?.writeText(text)
              .then(() => {
                setCopied(true);
                window.setTimeout(() => setCopied(false), 1200);
              })
              .catch(() => {});
          }}
        >
          {copied ? t("alogCopied") : <Copy strokeWidth={1.8} />}
        </button>
      </div>
      <pre>{text}</pre>
      {truncated && <p className="bs-alog-code-note">{t("alogTruncated")}</p>}
    </div>
  );
}

function opDuration(op: ActivityLogOp, nowMs: number): number | null {
  if (isLive(op.status)) return secondsBetween(op.createdAt, nowMs);
  return op.endedAt ? secondsBetween(op.createdAt, Date.parse(op.endedAt)) : null;
}

function opLabel(op: ActivityLogOp, t: Translate): string {
  const key = opLabelKey(op);
  return key ? t(key) : op.toolName || op.title || op.kind;
}

/** Collapsible code block with an expandable/collapsible output toggle. */
function FoldBlock({
  label,
  hideLabel,
  showLabel,
  text,
  truncated,
  tone,
  t,
}: {
  label: string;
  hideLabel: string;
  showLabel: string;
  text: string;
  truncated?: boolean;
  tone?: "danger";
  t: Translate;
}) {
  const [open, setOpen] = useState(true);
  return (
    <div className="bs-alog-fold" data-open={open || undefined}>
      <button
        type="button"
        className="bs-alog-fold-toggle"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <ChevronRight className="bs-alog-chevron" strokeWidth={1.8} />
        {open ? hideLabel : showLabel}
        <span className="sr-only">{label}</span>
      </button>
      {open && (
        <CodeBlock label={label} text={text} truncated={truncated} tone={tone} t={t} />
      )}
    </div>
  );
}

function OpDetail({
  op,
  botName,
  nowMs,
  locale,
  t,
}: {
  op: ActivityLogOp;
  botName: string;
  nowMs: number;
  locale: Locale;
  t: Translate;
}) {
  const failed = op.status === "failed" || op.kind === "error";
  const duration = opDuration(op, nowMs);
  const kindLabel = op.kind === "tool" ? t("alogKindTool") : null;
  const label = opLabel(op, t);
  return (
    <div className="bs-alog-detail">
      <h3 className="bs-alog-detail-title">{label}</h3>
      <div className="bs-alog-detail-meta">
        {[botName, clockTime(op.createdAt, locale), kindLabel, duration !== null ? formatDuration(duration) : null]
          .filter(Boolean)
          .join(" · ")}
        <span className="bs-alog-detail-status" data-tone={failed ? "danger" : undefined}>
          <StatusGlyph status={op.status} kind={op.kind} />
          {t(statusKey(op.status))}
        </span>
      </div>
      {op.toolName && (
        <p className="bs-alog-detail-tool">
          {t("alogToolName")} <code>{op.toolName}</code>
        </p>
      )}
      {op.detail && (
        <p className={cn("bs-alog-op-text", failed && "bs-alog-op-text-danger")}>{op.detail}</p>
      )}
      {op.kind === "reasoning" && !op.detail && !op.command && !op.output && (
        <p className="bs-alog-op-text">
          {(op.repeatCount ?? 1) > 1 ? `${t("alogTimes", { count: op.repeatCount ?? 1 })} · ` : ""}
          {t("alogThinkingNote")}
        </p>
      )}
      {op.input && (
        <FoldBlock
          label={t("alogInput")}
          hideLabel={t("alogHideInput")}
          showLabel={t("alogShowInput")}
          text={op.input}
          truncated={op.inputTruncated}
          t={t}
        />
      )}
      {op.command && (
        <FoldBlock
          label={t("alogOpCommand")}
          hideLabel={t("alogHideInput")}
          showLabel={t("alogShowInput")}
          text={op.command}
          truncated={op.commandTruncated}
          t={t}
        />
      )}
      {op.output && (
        <FoldBlock
          label={t("alogOutput")}
          hideLabel={t("alogHideOutput")}
          showLabel={t("alogShowOutput")}
          text={op.output}
          truncated={op.outputTruncated}
          t={t}
        />
      )}
    </div>
  );
}

/** Modal with the run's ordered steps on the left and the selected step's call on the right. */
function TaskModal({
  task,
  detail,
  failed,
  onRetry,
  botName,
  nowMs,
  locale,
  t,
  onClose,
}: {
  task: ActivityLogTask;
  detail: ActivityLogTaskDetail | undefined;
  failed: boolean;
  onRetry: () => void;
  botName: string;
  nowMs: number;
  locale: Locale;
  t: Translate;
  onClose: () => void;
}) {
  const live = isLive(task.status);
  const ops = (detail?.ops ?? []).filter((op) => op.kind !== "agent_message");
  const [selectedId, setSelectedId] = useState<string | null>(null);

  // Start on the step worth looking at (failed > running > last). Later refreshes keep the
  // user's selection unless that step disappeared.
  useEffect(() => {
    if (ops.length === 0) return;
    if (selectedId && ops.some((op) => op.id === selectedId)) return;
    setSelectedId(defaultOpId(ops));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [detail]);

  const stepsRef = useRef<HTMLElement | null>(null);
  useEffect(() => {
    stepsRef.current
      ?.querySelector<HTMLElement>('[aria-selected="true"]')
      ?.scrollIntoView?.({ block: "nearest" });
  }, [selectedId]);

  // Support arrow-key navigation across activity steps.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      if (ops.length === 0) return;
      event.preventDefault();
      const index = ops.findIndex((op) => op.id === selectedId);
      const next = ops[Math.max(0, Math.min(ops.length - 1, index + (event.key === "ArrowDown" ? 1 : -1)))];
      if (next) setSelectedId(next.id);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [ops, selectedId]);

  const title =
    task.title && task.title !== task.origin ? task.title : t(originKey(task.origin));
  const selected = ops.find((op) => op.id === selectedId) ?? null;
  const meta = [botName, t(statusKey(task.status)), clockTime(task.startedAt, locale)]
    .filter(Boolean)
    .join(" · ");

  return (
    <Modal
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={title}
      description={meta}
      closeLabel={t("close")}
      maxWidthClass="max-w-[860px]"
    >
      <div className="bs-alog-modal" data-testid="activity-run-modal">
        <nav ref={stepsRef} className="bs-alog-steps" aria-label={title} role="listbox">
          {!detail && failed ? (
            <div className="bs-alog-empty">
              <p>{t("alogLoadFailed")}</p>
              <button type="button" className="bs-alog-retry" onClick={onRetry}>
                {t("alogRetry")}
              </button>
            </div>
          ) : !detail ? (
            <div className="bs-alog-loading">
              <Spinner size={14} />
            </div>
          ) : ops.length === 0 ? (
            <p className="bs-alog-hint">{live ? t("alogOpThinking") : t("alogNoSteps")}</p>
          ) : (
            ops.map((op) => {
              const label = opLabel(op, t);
              const duration = opDuration(op, nowMs);
              const kindLabel = op.kind === "tool" ? t("alogKindTool") : null;
              const sub = [
                kindLabel && kindLabel !== label ? kindLabel : null,
                (op.repeatCount ?? 1) > 1 ? t("alogTimes", { count: op.repeatCount ?? 1 }) : null,
                duration ? formatDuration(duration) : null,
              ]
                .filter(Boolean)
                .join(" · ");
              return (
                <button
                  key={op.id}
                  type="button"
                  role="option"
                  aria-selected={op.id === selectedId}
                  className="bs-alog-step"
                  data-selected={op.id === selectedId || undefined}
                  data-status={op.status}
                  title={label}
                  onClick={() => setSelectedId(op.id)}
                >
                  <StatusGlyph status={op.status} kind={op.kind} />
                  <span className="bs-alog-step-main">
                    <span className="bs-alog-step-label">{label}</span>
                    {sub && <span className="bs-alog-step-sub">{sub}</span>}
                  </span>
                  <span className="bs-alog-step-time">{clockTime(op.createdAt, locale)}</span>
                </button>
              );
            })
          )}
          {detail?.truncated && <p className="bs-alog-hint">{t("alogStepsTruncated")}</p>}
        </nav>
        <div className="bs-alog-pane">
          {task.detail && task.status === "failed" && !selected && (
            <p className="bs-alog-op-text bs-alog-op-text-danger">{task.detail}</p>
          )}
          {selected && (
            <OpDetail op={selected} botName={botName} nowMs={nowMs} locale={locale} t={t} />
          )}
        </div>
      </div>
    </Modal>
  );
}

function TaskRow({
  task,
  botName,
  nowMs,
  locale,
  t,
  onOpen,
}: {
  task: ActivityLogTask;
  botName?: string;
  nowMs: number;
  locale: Locale;
  t: Translate;
  onOpen: () => void;
}) {
  const live = isLive(task.status);
  const title =
    task.title && task.title !== task.origin ? task.title : t(originKey(task.origin));
  const elapsed = live
    ? secondsBetween(task.startedAt, nowMs)
    : secondsBetween(task.startedAt, Date.parse(task.updatedAt));
  return (
    <button type="button" className="bs-alog-task-head" data-status={task.status} onClick={onOpen}>
      <StatusGlyph status={task.status} />
      <span className="bs-alog-task-main">
        <span className="bs-alog-task-title">{title}</span>
        <span className="bs-alog-task-meta">
          {[
            botName,
            task.status !== "completed" ? t(statusKey(task.status)) : null,
            clockTime(task.startedAt, locale),
          ]
            .filter(Boolean)
            .join(" · ")}
        </span>
      </span>
      <span className="bs-alog-task-time">{elapsed > 0 || live ? formatDuration(elapsed) : ""}</span>
      <ChevronRight className="bs-alog-chevron" strokeWidth={1.8} />
    </button>
  );
}

export interface BotActivityLogProps {
  api: WorkspaceApi | null;
  target: InspectorTarget;
  bots?: BotSummary[];
  locale: Locale;
  /** Run to expand first (e.g. the one whose status was clicked in chat). */
  focusRunId?: string | null;
  /** Changes whenever the user asks to focus again, so re-clicking re-expands. */
  focusSeq?: number;
  /** Called with the full run list after every successful poll. */
  onTasksChange?: (tasks: ActivityLogTask[]) => void;
}

export function BotActivityLog({
  api,
  target,
  bots,
  locale,
  focusRunId,
  focusSeq = 0,
  onTasksChange,
}: BotActivityLogProps) {
  const t = useCallback<Translate>(
    (key, vars) => {
      const raw = translate(locale, key);
      return vars
        ? raw.replace(/\{(\w+)\}/g, (m, k: string) =>
            k in vars ? String(vars[k]) : m,
          )
        : raw;
    },
    [locale],
  );
  const [tasks, setTasks] = useState<ActivityLogTask[] | null>(null);
  const [approvals, setApprovals] = useState<ActivityPendingApproval[]>([]);
  const [decidingApprovalId, setDecidingApprovalId] = useState<string | null>(null);
  const [approvalError, setApprovalError] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [openId, setOpenId] = useState<string | null>(null);
  const [detailFailed, setDetailFailed] = useState<Record<string, boolean>>({});
  const detailTicket = useRef<Record<string, number>>({});
  const detailInFlight = useRef<Record<string, boolean>>({});
  const [details, setDetails] = useState<Record<string, ActivityLogTaskDetail>>(
    {},
  );
  const [nowMs, setNowMs] = useState(() => Date.now());
  const onTasksChangeRef = useRef(onTasksChange);
  onTasksChangeRef.current = onTasksChange;

  const group = target.kind === "group";
  const id = target.id;
  const botName = (botId: string) => bots?.find((bot) => bot.id === botId)?.name;

  // Reset when switching conversations.
  useEffect(() => {
    setTasks(null);
    setApprovals([]);
    setApprovalError(null);
    setDetails({});
    setOpenId(null);
    setDetailFailed({});
    setFailed(false);
  }, [id]);

  const loadTasks = useCallback(async () => {
    if (!api) return;
    try {
      const [all, pendingApprovals] = await Promise.all([
        group ? api.getGroupActivityTasks?.(id) : api.getBotActivityTasks?.(id),
        !group && api.getBotPendingApprovals
          ? api.getBotPendingApprovals(id).catch(() => [])
          : Promise.resolve([]),
      ]);
      if (!all) throw new Error("Activity unavailable");
      onTasksChangeRef.current?.(all);
      setTasks(all);
      setApprovals(pendingApprovals);
      setFailed(false);
    } catch {
      setFailed(true);
      setTasks((cur) => cur ?? []);
    }
  }, [api, group, id]);

  const handleApprovalDecision = useCallback(
    async (approvalId: string, action: "approve" | "reject") => {
      if (!api?.decideActivityApproval || decidingApprovalId) return;
      setDecidingApprovalId(approvalId);
      setApprovalError(null);
      try {
        await api.decideActivityApproval(approvalId, action);
        setApprovals((cur) => cur.filter((a) => a.id !== approvalId));
        await loadTasks();
      } catch (err) {
        setApprovalError((err as Error)?.message || String(err));
      } finally {
        setDecidingApprovalId(null);
      }
    },
    [api, decidingApprovalId, loadTasks],
  );

  const loadDetail = useCallback(
    async (taskId: string) => {
      if (!api?.getActivityTaskDetail) return;
      // One request per run at a time: overlapping polls on a slow server would otherwise
      // all arrive "stale" and the modal would never show data.
      if (detailInFlight.current[taskId]) return;
      detailInFlight.current[taskId] = true;
      const ticket = (detailTicket.current[taskId] = (detailTicket.current[taskId] ?? 0) + 1);
      try {
        const d = await api.getActivityTaskDetail(taskId);
        if (detailTicket.current[taskId] !== ticket) return;
        setDetails((cur) => ({ ...cur, [taskId]: d }));
        setDetailFailed((cur) => (cur[taskId] ? { ...cur, [taskId]: false } : cur));
      } catch {
        if (detailTicket.current[taskId] !== ticket) return;
        // Keep the last loaded steps; only flag a failure when nothing was ever loaded.
        setDetailFailed((cur) => ({ ...cur, [taskId]: true }));
      } finally {
        detailInFlight.current[taskId] = false;
      }
    },
    [api],
  );

  // A run focused from chat opens its modal once per request (not again on remount).
  useEffect(() => {
    if (focusSeq > handledFocusSeq && focusRunId) {
      handledFocusSeq = focusSeq;
      setOpenId(focusRunId);
    }
  }, [focusRunId, focusSeq]);

  const openTask = tasks?.find((task) => task.id === openId) ?? null;
  const anyLive = useMemo(
    () => (tasks ?? []).some((task) => isLive(task.status)),
    [tasks],
  );

  // Poll the task list (fast while something runs) and refresh expanded live tasks' steps.
  useEffect(() => {
    void loadTasks();
    const timer = window.setInterval(
      () => void loadTasks(),
      anyLive ? LIVE_POLL_MS : IDLE_POLL_MS,
    );
    return () => window.clearInterval(timer);
  }, [loadTasks, anyLive, focusSeq]);

  // Load (and, while the run is live, refresh) the open run's steps.
  useEffect(() => {
    if (!tasks || !openId) return;
    const task = tasks.find((x) => x.id === openId);
    const have = details[openId];
    if (!have || (task && (isLive(task.status) || have.task?.status !== task.status))) {
      void loadDetail(openId);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tasks, openId, loadDetail]);

  useEffect(() => {
    if (!anyLive) return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [anyLive]);

  return (
    <div className="bs-alog" data-testid="bot-activity-log">
      {approvals.length > 0 ? (
        <section className="mb-3 space-y-2" data-testid="activity-pending-approvals">
          <div className="text-[11px] font-medium uppercase tracking-wide text-[var(--text-tertiary)]">
            {locale === "zh-CN" ? "待审批" : "Pending approvals"}
          </div>
          {approvalError ? (
            <div role="alert" className="text-caption text-red-600 dark:text-red-400">
              {approvalError}
            </div>
          ) : null}
          {approvals.map((approval) => {
            const isImessage = approval.kind === "imessage_send";
            const busy = decidingApprovalId === approval.id;
            return (
              <div
                key={approval.id}
                data-testid={`activity-approval-${approval.kind}`}
                className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] p-2.5 text-caption"
              >
                <div className="font-medium text-[var(--text-primary)]">
                  {isImessage
                    ? locale === "zh-CN"
                      ? `发送短信 / iMessage · ${approval.recipient || approval.title}`
                      : `Send Messages text · ${approval.recipient || approval.title}`
                    : approval.title}
                </div>
                {approval.detail ? (
                  <div className="mt-0.5 text-[var(--text-tertiary)]">{approval.detail}</div>
                ) : null}
                {(approval.bodyPreview || approval.preview) ? (
                  <p className="mt-1 line-clamp-3 whitespace-pre-wrap text-[var(--text-secondary)]">
                    {approval.bodyPreview || approval.preview}
                  </p>
                ) : null}
                {api?.decideActivityApproval ? (
                  <div className="mt-2 flex items-center gap-2">
                    <button
                      type="button"
                      disabled={busy}
                      data-testid={`activity-approval-approve-${approval.id}`}
                      className="rounded-[var(--radius-sm)] bg-[var(--accent-primary)] px-2.5 py-1 text-[12px] font-medium text-white disabled:opacity-50"
                      onClick={() => void handleApprovalDecision(approval.id, "approve")}
                    >
                      {isImessage
                        ? locale === "zh-CN"
                          ? "发送"
                          : "Send"
                        : locale === "zh-CN"
                          ? "批准"
                          : "Approve"}
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      data-testid={`activity-approval-reject-${approval.id}`}
                      className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] px-2.5 py-1 text-[12px] text-[var(--text-secondary)] disabled:opacity-50"
                      onClick={() => void handleApprovalDecision(approval.id, "reject")}
                    >
                      {isImessage
                        ? locale === "zh-CN"
                          ? "取消"
                          : "Discard"
                        : locale === "zh-CN"
                          ? "拒绝"
                          : "Reject"}
                    </button>
                  </div>
                ) : null}
              </div>
            );
          })}
        </section>
      ) : null}

      {tasks === null ? (
        <div className="bs-alog-loading">
          <Spinner size={16} />
        </div>
      ) : failed && tasks.length === 0 ? (
        <div className="bs-alog-empty">
          <p>{t("alogLoadFailed")}</p>
          <button
            type="button"
            className="bs-alog-retry"
            onClick={() => void loadTasks()}
          >
            {t("alogRetry")}
          </button>
        </div>
      ) : tasks.length === 0 ? (
        <div className="bs-alog-empty">
          <p>{t("alogEmpty")}</p>
        </div>
      ) : (
        <div className="bs-alog-tasks">
          {tasks.slice(0, MAX_TASKS).map((task) => (
            <TaskRow
              key={task.id}
              task={task}
              botName={group ? botName(task.botId) : undefined}
              nowMs={nowMs}
              locale={locale}
              t={t}
              onOpen={() => setOpenId(task.id)}
            />
          ))}
        </div>
      )}
      {openTask && (
        <TaskModal
          key={openTask.id}
          task={openTask}
          detail={details[openTask.id]}
          failed={Boolean(detailFailed[openTask.id]) && !details[openTask.id]}
          onRetry={() => void loadDetail(openTask.id)}
          botName={botName(openTask.botId) ?? target.name}
          nowMs={nowMs}
          locale={locale}
          t={t}
          onClose={() => setOpenId(null)}
        />
      )}
    </div>
  );
}
