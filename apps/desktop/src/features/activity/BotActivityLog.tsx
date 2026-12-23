// Bot activity log for the inspector "Activity" tab: the bot's recent runs, each expandable into
// its ordered tool-call steps (input, output, errors), refreshed live while a run is in flight.
// Logic follows OutcomeGo's activity panel (task -> ops, merged thinking steps, default step =
// failed > running > last); presentation uses BotSeat tokens and a narrow-panel timeline.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  ChevronRight,
  CircleAlert,
  CircleSlash,
  Clock3,
  Copy,
} from "lucide-react";
import { ChatBotAvatar } from "../chat/ChatTranscript";
import { Badge } from "../../components/ui/Badge";
import { Spinner } from "../../components/ui/Spinner";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type {
  ActivityLogOp,
  ActivityLogTask,
  ActivityLogTaskDetail,
  BotSummary,
} from "../../lib/types";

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
  if (tool === "CreateChannel") return "alogOpCreateChannel";
  if (/Memory|memory_/.test(tool)) return "alogOpMemory";
  if (/Todo/.test(tool)) return "alogOpTodo";
  if (tool === "Task") return "alogOpTask";
  if (/screen/i.test(tool)) return "alogOpScreen";
  return null;
}

/** OutcomeGo `defaultOpIndex`: failed, then running, then the last step. */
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

function OpRow({
  op,
  open,
  onToggle,
  nowMs,
  t,
}: {
  op: ActivityLogOp;
  open: boolean;
  onToggle: () => void;
  nowMs: number;
  t: Translate;
}) {
  const key = opLabelKey(op);
  const label = key ? t(key) : op.toolName || op.title || op.kind;
  const live = isLive(op.status);
  const duration = live
    ? secondsBetween(op.createdAt, nowMs)
    : op.endedAt
      ? secondsBetween(op.createdAt, Date.parse(op.endedAt))
      : null;
  const failed = op.status === "failed" || op.kind === "error";
  const hasDetail = Boolean(op.input || op.command || op.output || op.detail);
  const toolMeta = op.toolName && op.toolName !== label ? op.toolName : null;
  const repeatMeta =
    (op.repeatCount ?? 1) > 1
      ? t("alogTimes", { count: op.repeatCount ?? 1 })
      : null;

  return (
    <li
      className="bs-alog-op"
      data-status={op.status}
      data-open={open || undefined}
    >
      <button
        type="button"
        className="bs-alog-op-row"
        aria-expanded={hasDetail ? open : undefined}
        disabled={!hasDetail}
        onClick={onToggle}
      >
        <span className="bs-alog-op-rail" aria-hidden="true">
          <StatusGlyph status={op.status} kind={op.kind} />
        </span>
        <span className="bs-alog-op-main">
          <span
            className={cn("bs-alog-op-label", live && "bs-activity-shimmer")}
          >
            {label}
          </span>
          {toolMeta && (
            <span className="bs-alog-op-meta bs-alog-op-tool">{toolMeta}</span>
          )}
          {repeatMeta && <span className="bs-alog-op-meta">{repeatMeta}</span>}
        </span>
        {duration !== null && duration > 0 && (
          <span className="bs-alog-op-time">{formatDuration(duration)}</span>
        )}
        {hasDetail && (
          <ChevronRight className="bs-alog-chevron" strokeWidth={1.8} />
        )}
      </button>
      {open && hasDetail && (
        <div className="bs-alog-op-detail">
          {op.detail && !op.output && (
            <p
              className={cn(
                "bs-alog-op-text",
                failed && "bs-alog-op-text-danger",
              )}
            >
              {op.detail}
            </p>
          )}
          {op.input && (
            <CodeBlock
              label={t("alogInput")}
              text={op.input}
              truncated={op.inputTruncated}
              t={t}
            />
          )}
          {op.command && (
            <CodeBlock
              label={t("alogOpCommand")}
              text={op.command}
              truncated={op.commandTruncated}
              t={t}
            />
          )}
          {op.output && (
            <CodeBlock
              label={t("alogOutput")}
              text={op.output}
              truncated={op.outputTruncated}
              t={t}
            />
          )}
          {op.detail && op.output && failed && (
            <CodeBlock
              label={t("alogError")}
              text={op.detail}
              tone="danger"
              t={t}
            />
          )}
        </div>
      )}
    </li>
  );
}

function TaskCard({
  task,
  detail,
  expanded,
  onToggle,
  nowMs,
  locale,
  t,
}: {
  task: ActivityLogTask;
  detail: ActivityLogTaskDetail | undefined;
  expanded: boolean;
  onToggle: () => void;
  nowMs: number;
  locale: Locale;
  t: Translate;
}) {
  const live = isLive(task.status);
  const [openOpId, setOpenOpId] = useState<string | null>(null);
  const autoPicked = useRef(false);
  const ops = detail?.ops ?? [];
  const visibleOps = ops.filter((op) => op.kind !== "agent_message");

  // Open the step OutcomeGo would focus (failed > running > last) once its log first loads,
  // and keep following the running step while the task is live.
  useEffect(() => {
    if (!expanded || visibleOps.length === 0) return;
    const running = visibleOps.find((op) => isLive(op.status));
    if (!autoPicked.current || (live && running)) {
      autoPicked.current = true;
      setOpenOpId(defaultOpId(visibleOps));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [expanded, detail]);

  const title =
    task.title && task.title !== task.origin
      ? task.title
      : t(originKey(task.origin));
  const elapsed = live
    ? secondsBetween(task.startedAt, nowMs)
    : secondsBetween(task.startedAt, Date.parse(task.updatedAt));
  const toolSteps = visibleOps.filter((op) => op.kind !== "reasoning").length;

  return (
    <section
      className="bs-alog-task"
      data-status={task.status}
      data-expanded={expanded || undefined}
    >
      <button
        type="button"
        className="bs-alog-task-head"
        aria-expanded={expanded}
        onClick={onToggle}
      >
        <StatusGlyph status={task.status} />
        <span className="bs-alog-task-main">
          <span className="bs-alog-task-title">{title}</span>
          <span className="bs-alog-task-meta">
            {[
              task.status !== "completed" ? t(statusKey(task.status)) : null,
              title !== t(originKey(task.origin))
                ? t(originKey(task.origin))
                : null,
              clockTime(task.startedAt, locale),
              detail ? t("alogSteps", { count: toolSteps }) : null,
            ]
              .filter(Boolean)
              .join(" · ")}
          </span>
        </span>
        <span className="bs-alog-task-time">
          {live
            ? formatDuration(elapsed)
            : elapsed > 0
              ? formatDuration(elapsed)
              : ""}
        </span>
        <ChevronRight className="bs-alog-chevron" strokeWidth={1.8} />
      </button>
      {expanded && (
        <div className="bs-alog-task-body">
          {task.detail && task.status === "failed" && (
            <p className="bs-alog-op-text bs-alog-op-text-danger bs-alog-task-error">
              {task.detail}
            </p>
          )}
          {!detail ? (
            <div className="bs-alog-loading">
              <Spinner size={14} />
            </div>
          ) : visibleOps.length === 0 ? (
            <p className="bs-alog-hint">
              {live ? t("alogOpThinking") : t("alogNoSteps")}
            </p>
          ) : (
            <ol className="bs-alog-ops">
              {visibleOps.map((op) => (
                <OpRow
                  key={op.id}
                  op={op}
                  open={openOpId === op.id}
                  onToggle={() =>
                    setOpenOpId((cur) => (cur === op.id ? null : op.id))
                  }
                  nowMs={nowMs}
                  t={t}
                />
              ))}
            </ol>
          )}
          {detail?.truncated && (
            <p className="bs-alog-hint">{t("alogStepsTruncated")}</p>
          )}
        </div>
      )}
    </section>
  );
}

export interface BotActivityLogProps {
  api: WorkspaceApi | null;
  bot: BotSummary;
  locale: Locale;
  /** Run to expand first (e.g. the one whose status was clicked in chat). */
  focusRunId?: string | null;
  /** Changes whenever the user asks to focus again, so re-clicking re-expands. */
  focusSeq?: number;
}

export function BotActivityLog({
  api,
  bot,
  locale,
  focusRunId,
  focusSeq = 0,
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
  const [failed, setFailed] = useState(false);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [details, setDetails] = useState<Record<string, ActivityLogTaskDetail>>(
    {},
  );
  const [nowMs, setNowMs] = useState(() => Date.now());
  const initialised = useRef(false);

  // Reset when switching bots.
  useEffect(() => {
    setTasks(null);
    setDetails({});
    setExpanded(new Set());
    setFailed(false);
    initialised.current = false;
  }, [bot.id]);

  const loadTasks = useCallback(async () => {
    if (!api?.getBotActivityTasks) return;
    try {
      const next = (await api.getBotActivityTasks(bot.id)).slice(0, MAX_TASKS);
      setTasks(next);
      setFailed(false);
    } catch {
      setFailed(true);
      setTasks((cur) => cur ?? []);
    }
  }, [api, bot.id]);

  const loadDetail = useCallback(
    async (taskId: string) => {
      if (!api?.getActivityTaskDetail) return;
      try {
        const d = await api.getActivityTaskDetail(taskId);
        setDetails((cur) => ({ ...cur, [taskId]: d }));
      } catch {
        /* keep the last loaded steps */
      }
    },
    [api],
  );

  // Choose the initially expanded task: the focused run, else the live one, else the newest.
  useEffect(() => {
    if (!tasks || tasks.length === 0) return;
    const focus =
      focusRunId && tasks.some((task) => task.id === focusRunId)
        ? focusRunId
        : null;
    if (initialised.current && !focus) return;
    const pick =
      focus ?? tasks.find((task) => isLive(task.status))?.id ?? tasks[0]!.id;
    initialised.current = true;
    setExpanded((cur) => (cur.has(pick) ? cur : new Set([...cur, pick])));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tasks, focusRunId, focusSeq]);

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

  useEffect(() => {
    if (!tasks) return;
    for (const id of expanded) {
      const task = tasks.find((x) => x.id === id);
      const have = details[id];
      const stale =
        !have ||
        (task && (isLive(task.status) || have.task?.status !== task.status));
      if (stale) void loadDetail(id);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tasks, expanded, loadDetail]);

  useEffect(() => {
    if (!anyLive) return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [anyLive]);

  const runningCount = (tasks ?? []).filter((task) =>
    isLive(task.status),
  ).length;

  return (
    <div className="bs-alog" data-testid="bot-activity-log">
      <header className="bs-alog-header">
        <ChatBotAvatar
          bot={bot}
          name={bot.name}
          size={28}
          thinking={runningCount > 0}
        />
        <span className="bs-alog-header-main">
          <span className="bs-alog-header-name">{bot.name}</span>
          <span className="bs-alog-header-sub">{t("alogTitle")}</span>
        </span>
        {runningCount > 0 && (
          <Badge tone="success" size="sm" pulse>
            {t("alogStatusRunning")} {runningCount}
          </Badge>
        )}
      </header>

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
          {tasks.map((task) => (
            <TaskCard
              key={task.id}
              task={task}
              detail={details[task.id]}
              expanded={expanded.has(task.id)}
              onToggle={() =>
                setExpanded((cur) => {
                  const next = new Set(cur);
                  if (next.has(task.id)) next.delete(task.id);
                  else next.add(task.id);
                  return next;
                })
              }
              nowMs={nowMs}
              locale={locale}
              t={t}
            />
          ))}
        </div>
      )}
    </div>
  );
}
