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
  AlertTriangle,
  AtSign,
  Bot,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ClipboardList,
  FolderKanban,
  PackageCheck,
  RefreshCw,
  RotateCcw,
  Send,
  Settings2,
  ShieldAlert,
  UserRound,
  X,
  XCircle,
} from "lucide-react";
import { Badge, Banner, Button, Card, IconButton, Spinner, Textarea } from "../../components/ui";
import { generateUuidV4 } from "../../lib/uuid-polyfill";
import type { Locale } from "../../lib/theme";
import type { EntKey } from "../../i18n/enterprise";
import type { EnterpriseClient } from "./client";
import { ErrorBar, StatusBadge, formatTime, useEntT, type EntT } from "./shared";
import type {
  ProjectDeliverableReviewDecision,
  ProjectMentionTarget,
  ProjectMessageView,
  ProjectParticipantView,
  ProjectSeatView,
  ProjectSummaryView,
} from "./types";

export interface ProjectChatViewProps {
  project: ProjectSummaryView;
  client: EnterpriseClient;
  locale: Locale;
  paused: boolean;
  /** Bumps on `enterprise.project.*` / `channel.message.*` SSE events or reconnect. */
  refreshSeq: number;
  /** Current signed-in user ID (used to refine owner review controls when available). */
  currentUserId?: string | null;
  /** Navigate to the unified Project Spaces & Collaboration center (e.g. from the Authorize banner or header). */
  onOpenProjectSpaces?: (projectId: string) => void;
  /** Called after review/post/sync so parent shell can refresh project badges/unread counts. */
  onChanged?: () => void;
  /** Optional hook to mark the local project channel read when opened. */
  onMarkRead?: (localChannelId: string) => void;
}

interface MentionOption {
  key: string;
  target: ProjectMentionTarget;
  token: string;
  label: string;
  subtitle?: string;
  status?: string;
}

const TERMINAL_DELIVERY_STATUSES = new Set([
  "verified_accepted",
  "accepted",
  "rejected",
  "rework_requested",
  "cancelled",
  "paused_policy",
  "revoked_aborted",
]);

function readMetaString(meta: Record<string, unknown> | null, ...keys: string[]): string | null {
  if (!meta) return null;
  for (const key of keys) {
    const val = meta[key];
    if (typeof val === "string" && val.trim()) return val.trim();
  }
  return null;
}

function readMetaStringArray(meta: Record<string, unknown> | null, ...keys: string[]): string[] {
  if (!meta) return [];
  for (const key of keys) {
    const val = meta[key];
    if (Array.isArray(val)) {
      return val.filter((v): v is string => typeof v === "string" && v.trim().length > 0);
    }
  }
  return [];
}

interface CardEvidenceItem {
  title: string;
  summary: string;
  sourceType?: string;
}

function readMetaEvidence(meta: Record<string, unknown> | null): CardEvidenceItem[] {
  if (!meta) return [];
  const raw = meta.evidenceRefs ?? meta.evidence_refs ?? meta.authorizedEvidenceRefs ?? meta.evidence;
  if (!Array.isArray(raw)) return [];
  const out: CardEvidenceItem[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const o = item as Record<string, unknown>;
    const title = typeof o.title === "string" ? o.title.trim() : "";
    const summary = typeof o.summary === "string" ? o.summary.trim() : "";
    const sourceType =
      typeof o.sourceType === "string"
        ? o.sourceType
        : typeof o.source_type === "string"
          ? o.source_type
          : undefined;
    if (title || summary) out.push({ title: title || summary, summary, sourceType });
  }
  return out;
}

function mentionDisplayToken(m: ProjectMentionTarget): string {
  if (m.kind === "seat") {
    return m.handle || m.displayName || m.seatId;
  }
  return m.displayName || m.memberId;
}

function seatStatusLabel(status: string, t: EntT): string {
  if (
    status === "AUTHORIZED" ||
    status === "PENDING_AUTHORIZATION" ||
    status === "REVOKED" ||
    status === "REMOVED"
  ) {
    return t(`projectSeatStatus_${status}` as EntKey);
  }
  return status;
}

/** Highlight `@tokens` cleanly inside plain text messages. */
function renderContentWithMentions(content: string): ReactNode {
  const parts = content.split(/(@[^\s@]+)/g);
  return parts.map((part, idx) =>
    part.startsWith("@") && part.length > 1 ? (
      <span
        key={idx}
        className="rounded px-1 py-0.5 font-medium"
        style={{ background: "var(--accent-soft)", color: "var(--accent-text)" }}
      >
        {part}
      </span>
    ) : (
      <span key={idx}>{part}</span>
    ),
  );
}

function SenderHeader({
  msg,
  locale,
  t,
}: {
  msg: ProjectMessageView;
  locale: Locale;
  t: EntT;
}) {
  const isBot = msg.senderKind === "PRIMARY_BOT";
  const isSystem = msg.senderKind === "SYSTEM";
  return (
    <div className="mb-1 flex flex-wrap items-center gap-1.5 text-[12px]">
      <Badge
        tone={isBot ? "enterprise" : isSystem ? "neutral" : "info"}
        size="sm"
        icon={
          isBot ? (
            <Bot className="size-3" strokeWidth={2} />
          ) : isSystem ? undefined : (
            <UserRound className="size-3" strokeWidth={2} />
          )
        }
      >
        {isBot
          ? t("projectSenderPrimaryBot")
          : isSystem
            ? t("projectSenderSystem")
            : t("projectSenderHuman")}
      </Badge>
      <span className="font-semibold text-[var(--text-primary)]">{msg.senderDisplay}</span>
      {isBot && msg.ownerDisplay ? (
        <span className="text-[11.5px] text-[var(--text-tertiary)]">
          ({t("projectOwnerLabel")}: {msg.ownerDisplay})
        </span>
      ) : null}
      {msg.createdAt ? (
        <time className="ml-auto text-[11px] text-[var(--text-tertiary)]" dateTime={msg.createdAt}>
          {formatTime(msg.createdAt, locale)}
        </time>
      ) : null}
    </div>
  );
}

function TaskCardBlock({ msg, t }: { msg: ProjectMessageView; t: EntT }) {
  const [expanded, setExpanded] = useState(false);
  const title = readMetaString(msg.metadata, "title") || msg.content.split("\n")[0] || t("projectTaskCard");
  const instructions = readMetaString(msg.metadata, "instructions");
  const riskLevel = readMetaString(msg.metadata, "riskLevel", "risk_level");
  const criteria = readMetaStringArray(msg.metadata, "acceptanceCriteria", "acceptance_criteria");
  const targetSeat = msg.mentions.find((m) => m.kind === "seat");
  const targetLabel =
    (targetSeat ? `@${mentionDisplayToken(targetSeat)}` : null) ??
    readMetaString(msg.metadata, "recipientHandle", "targetHandle");

  return (
    <Card padded data-testid={`project-task-card-${msg.messageId}`} className="mt-1">
      <div className="flex items-start gap-2">
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={expanded ? t("collapse") : t("expand")}
          onClick={() => setExpanded((v) => !v)}
          className="mt-0.5 text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
        >
          {expanded ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />}
        </button>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone="info" size="sm" icon={<ClipboardList className="size-3" strokeWidth={2} />}>
              {t("projectTaskCard")}
            </Badge>
            <span className="text-[13.5px] font-semibold text-[var(--text-primary)]">{title}</span>
            {msg.cardStatus ? <StatusBadge status={msg.cardStatus} t={t} /> : null}
            {riskLevel ? (
              <Badge tone="neutral" size="sm">
                {t("risk")}: {riskLevel}
              </Badge>
            ) : null}
          </div>
          <div className="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 text-[12px] text-[var(--text-tertiary)]">
            <span>
              {t("projectCardFromSeat")}: {msg.senderDisplay}
              {msg.ownerDisplay ? ` (${msg.ownerDisplay})` : ""}
            </span>
            {targetLabel ? (
              <span>
                {t("projectCardToSeat")}: {targetLabel}
              </span>
            ) : null}
            {msg.cardRef?.deliveryVersion ? (
              <span>{t("projectDeliveryVersion", { version: msg.cardRef.deliveryVersion })}</span>
            ) : null}
            {msg.cardRef?.reworkRound ? (
              <span>{t("projectReworkRound", { round: msg.cardRef.reworkRound })}</span>
            ) : null}
          </div>
          {!expanded && msg.content ? (
            <p className="mt-1.5 line-clamp-2 whitespace-pre-wrap text-[12.5px] text-[var(--text-secondary)]">
              {msg.content}
            </p>
          ) : null}
          {expanded ? (
            <div className="mt-2 space-y-2 border-t border-[var(--border-hairline)] pt-2 text-[12.5px] text-[var(--text-secondary)]">
              {msg.content ? <p className="whitespace-pre-wrap">{msg.content}</p> : null}
              {instructions && instructions !== msg.content ? (
                <p className="whitespace-pre-wrap">{instructions}</p>
              ) : null}
              {criteria.length > 0 ? (
                <ul className="list-disc pl-4">
                  {criteria.map((c) => (
                    <li key={c}>{c}</li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>
    </Card>
  );
}

function DeliveryCardBlock({
  msg,
  projectId,
  canReview,
  readOnly,
  client,
  t,
  onReviewed,
}: {
  msg: ProjectMessageView;
  projectId: string;
  canReview: boolean;
  readOnly: boolean;
  client: EnterpriseClient;
  t: EntT;
  onReviewed: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [comment, setComment] = useState("");
  const [busyDecision, setBusyDecision] = useState<ProjectDeliverableReviewDecision | null>(null);
  const [reviewError, setReviewError] = useState<unknown>(null);

  const deliveryId = msg.cardRef?.deliveryId ?? readMetaString(msg.metadata, "deliveryId", "delivery_id");
  const title = readMetaString(msg.metadata, "title", "taskTitle") || t("projectDeliveryCard");
  const summary = readMetaString(msg.metadata, "summary", "summaryText") || msg.content;
  const reviewComment = readMetaString(msg.metadata, "comment", "reviewComment");
  const evidence = readMetaEvidence(msg.metadata);
  const targetSeat = msg.mentions.find((m) => m.kind === "seat");
  const normalizedStatus = (msg.cardStatus ?? "").trim().toLowerCase();
  const isReviewableStatus = !TERMINAL_DELIVERY_STATUSES.has(normalizedStatus);
  const showReviewControls = Boolean(deliveryId) && canReview && isReviewableStatus && !readOnly;

  const submitReview = async (decision: ProjectDeliverableReviewDecision) => {
    if (!deliveryId) return;
    setBusyDecision(decision);
    setReviewError(null);
    try {
      const lockVersion =
        typeof msg.metadata?.acceptanceLockVersion === "number"
          ? msg.metadata.acceptanceLockVersion
          : undefined;
      await client.reviewProjectDeliverable(projectId, deliveryId, {
        decision,
        ...(comment.trim() ? { comment: comment.trim() } : {}),
        ...(lockVersion !== undefined ? { expectedLockVersion: lockVersion } : {}),
      });
      setComment("");
      onReviewed();
    } catch (err) {
      setReviewError(err);
    } finally {
      setBusyDecision(null);
    }
  };

  return (
    <Card
      padded
      accentStripe={showReviewControls ? "accent" : "none"}
      data-testid={`project-delivery-card-${msg.messageId}`}
      className="mt-1"
    >
      <div className="flex items-start gap-2">
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={expanded ? t("collapse") : t("expand")}
          onClick={() => setExpanded((v) => !v)}
          className="mt-0.5 text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
        >
          {expanded ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />}
        </button>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone="accent" size="sm" icon={<PackageCheck className="size-3" strokeWidth={2} />}>
              {t("projectDeliveryCard")}
            </Badge>
            <span className="text-[13.5px] font-semibold text-[var(--text-primary)]">{title}</span>
            {msg.cardStatus ? <StatusBadge status={msg.cardStatus} t={t} /> : null}
            {msg.cardRef?.deliveryVersion ? (
              <Badge tone="neutral" size="sm">
                {t("projectDeliveryVersion", { version: msg.cardRef.deliveryVersion })}
              </Badge>
            ) : null}
            {msg.cardRef?.reworkRound ? (
              <Badge tone="warning" size="sm">
                {t("projectReworkRound", { round: msg.cardRef.reworkRound })}
              </Badge>
            ) : null}
          </div>
          <div className="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 text-[12px] text-[var(--text-tertiary)]">
            <span>
              {t("projectCardFromSeat")}: {msg.senderDisplay}
              {msg.ownerDisplay ? ` (${msg.ownerDisplay})` : ""}
            </span>
            {targetSeat ? (
              <span>
                {t("projectCardToSeat")}: @{mentionDisplayToken(targetSeat)}
              </span>
            ) : null}
          </div>
          <p className="mt-1.5 whitespace-pre-wrap text-[12.5px] text-[var(--text-secondary)]">
            {summary}
          </p>

          {expanded && evidence.length > 0 ? (
            <div className="mt-2 border-t border-[var(--border-hairline)] pt-2 text-[12px]">
              <div className="font-medium text-[var(--text-primary)]">{t("projectCardEvidence")}</div>
              <ul className="mt-1 list-disc space-y-1 pl-4 text-[var(--text-secondary)]">
                {evidence.map((ev, i) => (
                  <li key={`${ev.title}-${i}`}>
                    <span className="font-medium">{ev.title}</span>
                    {ev.summary && ev.summary !== ev.title ? ` — ${ev.summary}` : ""}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}

          {reviewComment ? (
            <p className="mt-2 text-[12px] text-[var(--text-secondary)]">
              {t("feedback")}: {reviewComment}
            </p>
          ) : null}

          {showReviewControls ? (
            <div
              className="mt-3 space-y-2 border-t border-[var(--border-hairline)] pt-2.5"
              data-testid={`delivery-review-actions-${msg.messageId}`}
            >
              <Textarea
                rows={2}
                aria-label={t("projectCardReviewComment")}
                placeholder={t("projectCardReviewComment")}
                value={comment}
                disabled={busyDecision !== null}
                onChange={(e) => setComment(e.target.value)}
              />
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="xs"
                  variant="primary"
                  loading={busyDecision === "accept"}
                  disabled={busyDecision !== null}
                  leftIcon={<CheckCircle2 className="size-3.5" strokeWidth={1.9} />}
                  onClick={() => void submitReview("accept")}
                >
                  {t("acceptDelivery")}
                </Button>
                <Button
                  size="xs"
                  variant="secondary"
                  loading={busyDecision === "rework"}
                  disabled={busyDecision !== null}
                  leftIcon={<RotateCcw className="size-3.5" strokeWidth={1.9} />}
                  onClick={() => void submitReview("rework")}
                >
                  {t("requestRework")}
                </Button>
                <Button
                  size="xs"
                  variant="danger"
                  loading={busyDecision === "reject"}
                  disabled={busyDecision !== null}
                  leftIcon={<XCircle className="size-3.5" strokeWidth={1.9} />}
                  onClick={() => void submitReview("reject")}
                >
                  {t("projectCardReject")}
                </Button>
              </div>
              <ErrorBar error={reviewError} t={t} />
            </div>
          ) : null}
        </div>
      </div>
    </Card>
  );
}

function DecisionRequestCardBlock({
  msg,
  allMessagesById,
  t,
}: {
  msg: ProjectMessageView;
  allMessagesById: Map<string, ProjectMessageView>;
  t: EntT;
}) {
  const [showRefs, setShowRefs] = useState(false);
  const referencedIds = msg.cardRef?.referencedMessageIds ?? [];
  const referencedMsgs = referencedIds
    .map((id) => allMessagesById.get(id))
    .filter((m): m is ProjectMessageView => Boolean(m));

  return (
    <Card
      padded
      accentStripe="warning"
      data-testid={`project-decision-request-${msg.messageId}`}
      className="mt-1 border border-[var(--status-warning-fg)]/30"
      style={{ background: "var(--status-warning-bg)" }}
    >
      <div className="flex items-start gap-2.5">
        <span
          className="mt-0.5 inline-flex size-6 shrink-0 items-center justify-center rounded-full"
          style={{ color: "var(--status-warning-fg)" }}
        >
          <AlertTriangle className="size-4" strokeWidth={2} />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone="warning" size="sm">
              {t("projectDecisionRequestCard")}
            </Badge>
            {msg.mentions.map((m, idx) => (
              <Badge
                key={`${m.kind}-${m.kind === "seat" ? m.seatId : m.memberId}-${idx}`}
                tone="info"
                size="sm"
              >
                @{mentionDisplayToken(m)}
              </Badge>
            ))}
          </div>
          <p className="mt-1.5 whitespace-pre-wrap text-[13px] font-medium text-[var(--text-primary)]">
            {renderContentWithMentions(msg.content)}
          </p>
          <p className="mt-1 text-[12px] text-[var(--text-secondary)]">
            {t("projectDecisionRequestHint")}
          </p>

          {referencedIds.length > 0 ? (
            <div className="mt-2">
              <button
                type="button"
                aria-expanded={showRefs}
                onClick={() => setShowRefs((v) => !v)}
                className="inline-flex items-center gap-1 text-[12px] font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                {showRefs ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
                <span>{t("projectReferencedMessages", { count: referencedIds.length })}</span>
              </button>
              {showRefs ? (
                <div className="mt-1.5 space-y-1 rounded-lg bg-[var(--bg-surface-card)]/80 p-2 text-[12px]">
                  {referencedMsgs.length > 0
                    ? referencedMsgs.map((rm) => (
                        <div key={rm.messageId} className="text-[var(--text-secondary)]">
                          <span className="font-medium text-[var(--text-primary)]">
                            #{rm.sequence} {rm.senderDisplay}:
                          </span>{" "}
                          {rm.content}
                        </div>
                      ))
                    : referencedIds.map((id) => (
                        <div key={id} className="font-mono text-[11px] text-[var(--text-tertiary)]">
                          {id}
                        </div>
                      ))}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>
    </Card>
  );
}

const MESSAGE_PAGE_SIZE = 200;
const CARD_REFRESH_LOOKBACK = 50;
const MAX_CATCHUP_PAGES = 25;

function mergeProjectMessages(
  existing: ProjectMessageView[],
  incoming: ProjectMessageView[],
): ProjectMessageView[] {
  const byId = new Map<string, ProjectMessageView>();
  for (const m of existing) byId.set(m.messageId, m);
  for (const m of incoming) byId.set(m.messageId, m);
  return Array.from(byId.values()).sort(
    (a, b) => a.sequence - b.sequence || a.messageId.localeCompare(b.messageId),
  );
}

/**
 * Project space group chat timeline + composer (Hub Spec 014 Req 5, 6, 6A, 8 / Task 4.4).
 */
export function ProjectChatView({
  project,
  client,
  locale,
  paused,
  refreshSeq,
  currentUserId = null,
  onOpenProjectSpaces,
  onChanged,
  onMarkRead,
}: ProjectChatViewProps) {
  const t = useEntT(locale);
  const [messages, setMessages] = useState<ProjectMessageView[]>([]);
  const [seats, setSeats] = useState<ProjectSeatView[]>([]);
  const [participants, setParticipants] = useState<ProjectParticipantView[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  const [hasOlderMessages, setHasOlderMessages] = useState(false);
  const [error, setError] = useState<unknown>(null);

  // Composer + @ mention picker state
  const [draft, setDraft] = useState("");
  const [selectedMentions, setSelectedMentions] = useState<
    Array<{ token: string; target: ProjectMentionTarget }>
  >([]);
  const [mentionQuery, setMentionQuery] = useState<string | null>(null);
  const [mentionTriggerIndex, setMentionTriggerIndex] = useState<number | null>(null);
  const [mentionActiveIdx, setMentionActiveIdx] = useState(0);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<unknown>(null);

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const loadGen = useRef(0);
  const lastLoadedSeqRef = useRef(0);
  const earliestLoadedSeqRef = useRef<number | null>(null);
  const lastHandledRefreshSeqRef = useRef(refreshSeq);

  const catchUpForward = useCallback(
    async (startAfter: number, gen: number) => {
      let cursor = startAfter;
      let localChannelId: string | null = null;
      const collected: ProjectMessageView[] = [];
      for (let page = 0; page < MAX_CATCHUP_PAGES; page += 1) {
        const res = await client.listProjectMessages(project.projectId, {
          afterSequence: cursor,
          limit: MESSAGE_PAGE_SIZE,
        });
        if (loadGen.current !== gen) return null;
        if (res.localChannelId) localChannelId = res.localChannelId;
        const batch = res.messages;
        if (batch.length === 0) break;
        collected.push(...batch);
        const batchMax = batch.reduce((max, m) => Math.max(max, m.sequence), cursor);
        if (batchMax <= cursor) break;
        cursor = batchMax;
        if (res.latestSequence > 0 && cursor >= res.latestSequence) break;
        if (batch.length < MESSAGE_PAGE_SIZE && res.latestSequence <= cursor) break;
      }
      return { messages: collected, localChannelId };
    },
    [client, project.projectId],
  );

  const loadData = useCallback(
    async (opts?: { silent?: boolean; mode?: "initial" | "incremental" | "refresh_tail" }) => {
      const gen = ++loadGen.current;
      const mode = opts?.mode ?? "initial";
      if (!opts?.silent) setLoading(true);
      try {
        const lastSeq = lastLoadedSeqRef.current;
        let incoming: ProjectMessageView[];
        let localChannelId: string | null = null;
        let seatRes;

        if (mode === "refresh_tail" && lastSeq > 0) {
          // 1. Catch up forward from `lastSeq` first so newer messages are never truncated.
          const [forwardRes, seatsData] = await Promise.all([
            catchUpForward(lastSeq, gen),
            client.listProjectSeats(project.projectId),
          ]);
          if (loadGen.current !== gen || !forwardRes) return;
          seatRes = seatsData;
          localChannelId = forwardRes.localChannelId;

          // 2. Refresh recent card statuses with a bounded look-back window merged by messageId.
          const lookbackAfter = Math.max(0, lastSeq - CARD_REFRESH_LOOKBACK);
          const lookbackRes = await client.listProjectMessages(project.projectId, {
            afterSequence: lookbackAfter,
            limit: CARD_REFRESH_LOOKBACK,
          });
          if (loadGen.current !== gen) return;
          if (!localChannelId && lookbackRes.localChannelId) {
            localChannelId = lookbackRes.localChannelId;
          }
          incoming = [...lookbackRes.messages, ...forwardRes.messages];
        } else if (mode === "incremental" && lastSeq > 0) {
          const [forwardRes, seatsData] = await Promise.all([
            catchUpForward(lastSeq, gen),
            client.listProjectSeats(project.projectId),
          ]);
          if (loadGen.current !== gen || !forwardRes) return;
          seatRes = seatsData;
          localChannelId = forwardRes.localChannelId;
          incoming = forwardRes.messages;
        } else {
          const [msgRes, seatsData] = await Promise.all([
            client.listProjectMessages(project.projectId, { limit: MESSAGE_PAGE_SIZE }),
            client.listProjectSeats(project.projectId),
          ]);
          if (loadGen.current !== gen) return;
          seatRes = seatsData;
          localChannelId = msgRes.localChannelId;
          incoming = msgRes.messages;
        }

        if (mode === "initial") {
          const sorted = mergeProjectMessages([], incoming);
          setMessages(sorted);
          const maxSeq = sorted.reduce((max, m) => Math.max(max, m.sequence), 0);
          lastLoadedSeqRef.current = maxSeq;
          const earliest = sorted.length > 0 ? sorted[0].sequence : null;
          earliestLoadedSeqRef.current = earliest;
          setHasOlderMessages(earliest !== null && earliest > 1);
        } else {
          setMessages((prev) => {
            const merged = mergeProjectMessages(prev, incoming);
            const maxSeq = merged.reduce((max, m) => Math.max(max, m.sequence), lastLoadedSeqRef.current);
            lastLoadedSeqRef.current = maxSeq;
            if (earliestLoadedSeqRef.current === null && merged.length > 0) {
              earliestLoadedSeqRef.current = merged[0].sequence;
              setHasOlderMessages(merged[0].sequence > 1);
            }
            return merged;
          });
        }
        setSeats(seatRes.seats);
        setParticipants(seatRes.participants);
        setError(null);
        const localCid = localChannelId ?? project.localChannelId;
        if (localCid) onMarkRead?.(localCid);
      } catch (err) {
        if (loadGen.current === gen) setError(err);
      } finally {
        if (loadGen.current === gen) setLoading(false);
      }
    },
    [catchUpForward, client, project.projectId, project.localChannelId, onMarkRead],
  );

  const loadEarlierMessages = useCallback(async () => {
    const earliest = earliestLoadedSeqRef.current;
    if (loadingEarlier || !hasOlderMessages || earliest === null || earliest <= 1) {
      if (earliest !== null && earliest <= 1) setHasOlderMessages(false);
      return;
    }
    const gen = loadGen.current;
    setLoadingEarlier(true);
    try {
      const startAfter = Math.max(0, earliest - 1 - MESSAGE_PAGE_SIZE);
      const fetchLimit = Math.min(MESSAGE_PAGE_SIZE, Math.max(1, earliest - 1 - startAfter));
      const msgRes = await client.listProjectMessages(project.projectId, {
        afterSequence: startAfter,
        limit: fetchLimit,
      });
      if (loadGen.current !== gen) return;
      const olderBatch = msgRes.messages.filter((m) => m.sequence < earliest);
      if (msgRes.messages.length > 0) {
        setMessages((prev) => {
          const merged = mergeProjectMessages(prev, msgRes.messages);
          const maxSeq = merged.reduce((max, m) => Math.max(max, m.sequence), lastLoadedSeqRef.current);
          lastLoadedSeqRef.current = maxSeq;
          return merged;
        });
      }
      if (olderBatch.length > 0) {
        const nextEarliest = olderBatch.reduce(
          (min, m) => Math.min(min, m.sequence),
          earliest,
        );
        earliestLoadedSeqRef.current = nextEarliest;
        setHasOlderMessages(startAfter > 0 && nextEarliest > 1);
      } else if (startAfter === 0) {
        earliestLoadedSeqRef.current = 1;
        setHasOlderMessages(false);
      } else {
        earliestLoadedSeqRef.current = startAfter + 1;
        setHasOlderMessages(true);
      }
      setError(null);
    } catch (err) {
      if (loadGen.current === gen) setError(err);
    } finally {
      if (loadGen.current === gen) setLoadingEarlier(false);
    }
  }, [client, project.projectId, loadingEarlier, hasOlderMessages]);

  // Reset state when switching projects
  useEffect(() => {
    setMessages([]);
    setSeats([]);
    setParticipants([]);
    setDraft("");
    setSelectedMentions([]);
    setMentionQuery(null);
    setMentionTriggerIndex(null);
    setSendError(null);
    setHasOlderMessages(false);
    setLoadingEarlier(false);
    lastLoadedSeqRef.current = 0;
    earliestLoadedSeqRef.current = null;
    lastHandledRefreshSeqRef.current = refreshSeq;
    void loadData({ mode: "initial" });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `refreshSeq` is handled by the incremental SSE effect below
  }, [project.projectId, loadData]);

  // Live incremental refresh on SSE events (`enterprise.project.*`, `channel.message.*`)
  useEffect(() => {
    if (refreshSeq <= 0 || refreshSeq === lastHandledRefreshSeqRef.current) return;
    lastHandledRefreshSeqRef.current = refreshSeq;
    void loadData({ silent: true, mode: "incremental" });
  }, [refreshSeq, loadData]);

  const archived = project.status === "ARCHIVED";

  // Resolve this user's seats from fresh seat data when available, falling back to project.mySeats
  const mySeats = useMemo(() => {
    const mySeatIdSet = new Set(project.mySeats.map((s) => s.seatId));
    if (seats.length > 0 && mySeatIdSet.size > 0) {
      return seats.filter((s) => mySeatIdSet.has(s.seatId) && s.status !== "REMOVED");
    }
    return project.mySeats.filter((s) => s.status !== "REMOVED");
  }, [project.mySeats, seats]);

  const mySeatIdSet = useMemo(() => new Set(mySeats.map((s) => s.seatId)), [mySeats]);

  const needsAuthorization = useMemo(
    () => !archived && mySeats.some((s) => s.status !== "AUTHORIZED"),
    [archived, mySeats],
  );

  // Combine participants from /seats response + human senders already in thread (excluding guests).
  const allParticipants = useMemo<ProjectParticipantView[]>(() => {
    const map = new Map<string, ProjectParticipantView>();
    for (const p of participants) {
      if (p.projectRole && p.projectRole.trim().toUpperCase() === "GUEST") continue;
      map.set(p.memberId, p);
    }
    for (const msg of messages) {
      if (msg.senderKind === "HUMAN" && msg.senderMemberId && !map.has(msg.senderMemberId)) {
        map.set(msg.senderMemberId, {
          memberId: msg.senderMemberId,
          displayName: msg.senderDisplay || msg.senderMemberId,
          projectRole: null,
        });
      }
    }
    return Array.from(map.values());
  }, [participants, messages]);

  const mentionOptions = useMemo<MentionOption[]>(() => {
    const seatOpts: MentionOption[] = seats
      .filter((s) => s.status !== "REMOVED")
      .map((s) => {
        const handle = s.mentionHandle || s.botDisplayName || s.ownerDisplayName || s.seatId;
        return {
          key: `seat:${s.seatId}`,
          target: {
            kind: "seat",
            seatId: s.seatId,
            handle: s.mentionHandle ?? handle,
            displayName: s.botDisplayName ?? s.mentionHandle ?? handle,
          },
          token: handle,
          label: `@${handle}`,
          subtitle: s.ownerDisplayName
            ? `${t("projectOwnerLabel")}: ${s.ownerDisplayName}`
            : undefined,
          status: s.status,
        };
      });

    const memberOpts: MentionOption[] = allParticipants.map((p) => ({
      key: `member:${p.memberId}`,
      target: {
        kind: "member",
        memberId: p.memberId,
        displayName: p.displayName,
      },
      token: p.displayName,
      label: `@${p.displayName}`,
      subtitle: t("projectSenderHuman"),
    }));

    const q = (mentionQuery ?? "").trim().toLowerCase();
    const all = [...seatOpts, ...memberOpts];
    if (!q) return all;
    return all.filter((opt) =>
      `${opt.token} ${opt.label} ${opt.subtitle ?? ""}`.toLowerCase().includes(q),
    );
  }, [seats, allParticipants, mentionQuery, t]);

  const seatMentionOptions = useMemo(
    () => mentionOptions.filter((o) => o.target.kind === "seat"),
    [mentionOptions],
  );
  const participantMentionOptions = useMemo(
    () => mentionOptions.filter((o) => o.target.kind === "member"),
    [mentionOptions],
  );

  const messagesById = useMemo(
    () => new Map(messages.map((m) => [m.messageId, m])),
    [messages],
  );

  const updateMentionFromCursor = (value: string, cursorPos: number) => {
    const beforeCursor = value.slice(0, cursorPos);
    const match = /(^|\s)@([^\s@]*)$/.exec(beforeCursor);
    if (match) {
      const atIdx = beforeCursor.lastIndexOf("@");
      setMentionTriggerIndex(atIdx);
      setMentionQuery(match[2] ?? "");
      setMentionActiveIdx(0);
    } else {
      setMentionTriggerIndex(null);
      setMentionQuery(null);
    }
  };

  const selectMentionOption = (opt: MentionOption) => {
    const insertToken = `@${opt.token} `;
    let nextDraft: string;
    if (mentionTriggerIndex !== null) {
      const caret = textareaRef.current?.selectionStart ?? draft.length;
      nextDraft = `${draft.slice(0, mentionTriggerIndex)}${insertToken}${draft.slice(caret)}`;
    } else {
      const needsSpace = draft.length > 0 && !/\s$/.test(draft);
      nextDraft = `${draft}${needsSpace ? " " : ""}${insertToken}`;
    }
    setDraft(nextDraft);
    setSelectedMentions((prev) => {
      const key =
        opt.target.kind === "seat" ? `seat:${opt.target.seatId}` : `member:${opt.target.memberId}`;
      if (
        prev.some(
          (item) =>
            (item.target.kind === "seat"
              ? `seat:${item.target.seatId}`
              : `member:${item.target.memberId}`) === key,
        )
      ) {
        return prev;
      }
      return [...prev, { token: opt.token, target: opt.target }];
    });
    setMentionTriggerIndex(null);
    setMentionQuery(null);
    window.setTimeout(() => textareaRef.current?.focus(), 0);
  };

  const openMentionPickerManually = () => {
    if (mentionQuery !== null) {
      setMentionQuery(null);
      setMentionTriggerIndex(null);
      return;
    }
    setMentionTriggerIndex(null);
    setMentionQuery("");
    setMentionActiveIdx(0);
  };

  const canReviewDelivery = (msg: ProjectMessageView): boolean => {
    if (archived || paused) return false;
    // Never let the delivering party review its own delivery when we can tell
    if (currentUserId && msg.senderMemberId === currentUserId) return false;
    if (msg.senderSeatId && mySeatIdSet.has(msg.senderSeatId)) return false;
    // If the delivery card @-mentions one of my seats, I am the initiating owner
    if (msg.mentions.some((m) => m.kind === "seat" && mySeatIdSet.has(m.seatId))) return true;
    // Or if metadata explicitly identifies me as initiator
    const initiatorId = readMetaString(msg.metadata, "initiatorMemberId", "senderMemberId");
    if (currentUserId && initiatorId && initiatorId === currentUserId) return true;
    // If I own a seat in this project that isn't the sender seat, allow owner review (Hub enforces authority)
    return mySeatIdSet.size > 0;
  };

  const handleSend = async () => {
    const content = draft.trim();
    if (!content || archived || paused || sending) return;
    setSending(true);
    setSendError(null);
    try {
      // Keep only structured mentions whose @token is still present in the message text
      const activeMentions = selectedMentions
        .filter((item) => content.includes(`@${item.token}`))
        .map((item) => item.target);
      const res = await client.postProjectMessage(project.projectId, {
        content,
        mentions: activeMentions.length > 0 ? activeMentions : undefined,
        clientRequestId: generateUuidV4(),
      });
      setMessages((prev) => {
        const merged = mergeProjectMessages(prev, [res.message]);
        lastLoadedSeqRef.current = Math.max(lastLoadedSeqRef.current, res.message.sequence);
        if (earliestLoadedSeqRef.current === null && merged.length > 0) {
          earliestLoadedSeqRef.current = merged[0].sequence;
          setHasOlderMessages(merged[0].sequence > 1);
        }
        return merged;
      });
      setDraft("");
      setSelectedMentions([]);
      setMentionQuery(null);
      setMentionTriggerIndex(null);
      onChanged?.();
    } catch (err) {
      setSendError(err);
    } finally {
      setSending(false);
    }
  };

  const handleComposerKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (mentionQuery !== null) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        if (mentionOptions.length > 0) {
          setMentionActiveIdx((idx) => (idx + 1) % mentionOptions.length);
        }
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        if (mentionOptions.length > 0) {
          setMentionActiveIdx((idx) => (idx - 1 + mentionOptions.length) % mentionOptions.length);
        }
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        const chosen = mentionOptions[mentionActiveIdx];
        if (chosen) {
          e.preventDefault();
          selectMentionOption(chosen);
          return;
        }
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setMentionQuery(null);
        setMentionTriggerIndex(null);
        return;
      }
    }
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void handleSend();
    }
  };

  return (
    <div
      data-testid={`project-chat-view-${project.projectId}`}
      className="flex h-full min-h-0 flex-1 flex-col bg-[var(--bg-canvas)]"
    >
      {/* Header */}
      <header className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border-hairline)] px-5 py-3">
        <div className="flex min-w-0 items-center gap-2.5">
          <span
            className="inline-flex size-8 shrink-0 items-center justify-center rounded-[10px]"
            style={{
              background: "var(--status-enterprise-bg)",
              color: "var(--status-enterprise-fg)",
            }}
          >
            <FolderKanban className="size-4" strokeWidth={1.9} />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h1 className="truncate text-[15px] font-semibold text-[var(--text-primary)]">
                {project.name}
              </h1>
              <Badge tone="enterprise" size="sm">
                {t("projectTag")}
              </Badge>
              {archived ? (
                <Badge tone="neutral" size="sm">
                  {t("projectArchivedTag")}
                </Badge>
              ) : null}
            </div>
            <p className="truncate text-[12px] text-[var(--text-tertiary)]">
              {t("projectSeatsSummary", {
                authorized:
                  seats.length > 0
                    ? seats.filter((s) => s.status === "AUTHORIZED").length
                    : project.authorizedSeatCount,
                total: seats.length > 0 ? seats.length : project.seatCount,
              })}
              {project.description ? ` · ${project.description}` : ""}
            </p>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {loading ? <Spinner size={14} /> : null}
          <IconButton
            label={t("refresh")}
            size="sm"
            onClick={() => void loadData({ mode: "refresh_tail" })}
          >
            <RefreshCw className="size-3.5" strokeWidth={1.75} />
          </IconButton>
          {onOpenProjectSpaces ? (
            <Button
              size="xs"
              variant="secondary"
              leftIcon={<Settings2 className="size-3.5" strokeWidth={1.75} />}
              onClick={() => onOpenProjectSpaces(project.projectId)}
            >
              {t("projectManageSpaces")}
            </Button>
          ) : null}
        </div>
      </header>

      {/* Banners (Unauthorized seat / Archived read-only / Load errors) */}
      <div className="shrink-0 space-y-2 px-5 pt-3">
        {needsAuthorization ? (
          <Banner
            tone="warning"
            icon={<ShieldAlert className="size-4" strokeWidth={1.9} />}
            data-testid="project-seat-unauthorized-banner"
            action={
              onOpenProjectSpaces ? (
                <Button
                  size="xs"
                  variant="primary"
                  data-testid="project-go-authorize-btn"
                  onClick={() => onOpenProjectSpaces(project.projectId)}
                >
                  {t("projectGoAuthorize")}
                </Button>
              ) : undefined
            }
          >
            {t("projectSeatUnauthorizedBanner")}
          </Banner>
        ) : null}
        {archived ? (
          <Banner tone="info" data-testid="project-archived-banner">
            {t("projectArchivedReadOnlyBanner")}
          </Banner>
        ) : null}
        <ErrorBar error={error} t={t} onRetry={() => void loadData()} />
      </div>

      {/* Chronological Timeline */}
      <div
        ref={scrollRef}
        data-testid="project-chat-timeline"
        className="flex-1 min-h-0 overflow-y-auto px-5 py-4 space-y-3"
        aria-live="polite"
      >
        {hasOlderMessages ? (
          <div className="flex justify-center pb-1">
            <Button
              size="xs"
              variant="secondary"
              loading={loadingEarlier}
              disabled={loadingEarlier}
              data-testid="project-load-earlier-btn"
              onClick={() => void loadEarlierMessages()}
            >
              {loadingEarlier
                ? t("projectLoadingEarlierMessages")
                : t("projectLoadEarlierMessages")}
            </Button>
          </div>
        ) : null}

        {!loading && messages.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-subtle)] px-4 py-10 text-center text-[13px] text-[var(--text-secondary)]">
            {t("emptyMessages")}
          </div>
        ) : null}

        {messages.map((msg) => {
          if (msg.messageType === "system") {
            return (
              <div
                key={msg.messageId}
                data-testid={`project-msg-${msg.messageId}`}
                data-sender-kind={msg.senderKind}
                className="flex justify-center py-1"
              >
                <div className="inline-flex flex-wrap items-center gap-1.5 rounded-full bg-[var(--bg-surface-subtle)] px-3 py-1 text-[12px] text-[var(--text-tertiary)]">
                  <Badge tone="neutral" size="sm">
                    {t("projectSenderSystem")}
                  </Badge>
                  <span>{msg.content}</span>
                  {msg.createdAt ? (
                    <time className="text-[11px] opacity-80" dateTime={msg.createdAt}>
                      · {formatTime(msg.createdAt, locale)}
                    </time>
                  ) : null}
                </div>
              </div>
            );
          }

          return (
            <article
              key={msg.messageId}
              data-testid={`project-msg-${msg.messageId}`}
              data-sender-kind={msg.senderKind}
              data-message-type={msg.messageType}
              className="mx-auto max-w-[760px]"
            >
              <SenderHeader msg={msg} locale={locale} t={t} />

              {msg.messageType === "task_card" ? (
                <TaskCardBlock msg={msg} t={t} />
              ) : msg.messageType === "delivery_card" ? (
                <DeliveryCardBlock
                  msg={msg}
                  projectId={project.projectId}
                  canReview={canReviewDelivery(msg)}
                  readOnly={archived || paused}
                  client={client}
                  t={t}
                  onReviewed={() => {
                    void loadData({ silent: true, mode: "refresh_tail" });
                    onChanged?.();
                  }}
                />
              ) : msg.messageType === "decision_request" ? (
                <DecisionRequestCardBlock msg={msg} allMessagesById={messagesById} t={t} />
              ) : (
                <div
                  className="rounded-xl px-3.5 py-2.5 text-[13.5px] leading-[21px] text-[var(--text-primary)]"
                  style={{
                    background:
                      msg.senderKind === "HUMAN"
                        ? "var(--chat-user-bg, var(--bg-surface-subtle))"
                        : "var(--bg-surface-card)",
                    boxShadow: "inset 0 0 0 1px var(--border-hairline)",
                  }}
                >
                  <div className="whitespace-pre-wrap break-words">
                    {renderContentWithMentions(msg.content)}
                  </div>
                  {msg.pairRound?.final ? (
                    <div className="mt-2">
                      <Badge tone="warning" size="sm">
                        {t("projectPairFinalRound", {
                          current: msg.pairRound.current,
                          limit: msg.pairRound.limit,
                        })}
                      </Badge>
                    </div>
                  ) : null}
                </div>
              )}
            </article>
          );
        })}
      </div>

      {/* Composer (hidden when archived) */}
      {!archived ? (
        <div className="shrink-0 border-t border-[var(--border-hairline)] px-5 py-3">
          <div className="relative mx-auto max-w-[760px]">
            {/* @ Mention Popover */}
            {mentionQuery !== null ? (
              <div
                role="listbox"
                aria-label={t("projectMentionTrigger")}
                data-testid="project-mention-picker"
                className="bs-menu bs-glass-overlay absolute bottom-full left-0 z-20 mb-2 max-h-[260px] w-full max-w-[380px] overflow-y-auto"
              >
                {mentionOptions.length === 0 ? (
                  <div className="px-3 py-4 text-center text-[12px] text-[var(--text-tertiary)]">
                    {t("projectMentionEmpty")}
                  </div>
                ) : (
                  <>
                    {seatMentionOptions.length > 0 ? (
                      <div>
                        <div className="bs-menu-label">{t("projectMentionSeatsGroup")}</div>
                        {seatMentionOptions.map((opt) => {
                          const flatIdx = mentionOptions.indexOf(opt);
                          const active = flatIdx === mentionActiveIdx;
                          return (
                            <button
                              key={opt.key}
                              type="button"
                              role="option"
                              aria-selected={active}
                              data-testid={`mention-option-${opt.key}`}
                              onMouseEnter={() => setMentionActiveIdx(flatIdx)}
                              onClick={() => selectMentionOption(opt)}
                              className={`bs-menu-item w-full justify-between text-left cursor-pointer ${
                                active ? "bg-[var(--accent-soft)] text-[var(--accent-text)]" : ""
                              }`}
                            >
                              <span className="flex min-w-0 items-center gap-2">
                                <Bot className="size-3.5 shrink-0" strokeWidth={1.9} />
                                <span className="min-w-0">
                                  <span className="block truncate font-medium">{opt.label}</span>
                                  {opt.subtitle ? (
                                    <span className="block truncate text-[11px] text-[var(--text-tertiary)]">
                                      {opt.subtitle}
                                    </span>
                                  ) : null}
                                </span>
                              </span>
                              {opt.status ? (
                                <Badge
                                  tone={opt.status === "AUTHORIZED" ? "success" : "warning"}
                                  size="sm"
                                >
                                  {seatStatusLabel(opt.status, t)}
                                </Badge>
                              ) : null}
                            </button>
                          );
                        })}
                      </div>
                    ) : null}
                    {participantMentionOptions.length > 0 ? (
                      <div>
                        <div className="bs-menu-label">{t("projectMentionParticipantsGroup")}</div>
                        {participantMentionOptions.map((opt) => {
                          const flatIdx = mentionOptions.indexOf(opt);
                          const active = flatIdx === mentionActiveIdx;
                          return (
                            <button
                              key={opt.key}
                              type="button"
                              role="option"
                              aria-selected={active}
                              data-testid={`mention-option-${opt.key}`}
                              onMouseEnter={() => setMentionActiveIdx(flatIdx)}
                              onClick={() => selectMentionOption(opt)}
                              className={`bs-menu-item w-full justify-between text-left cursor-pointer ${
                                active ? "bg-[var(--accent-soft)] text-[var(--accent-text)]" : ""
                              }`}
                            >
                              <span className="flex min-w-0 items-center gap-2">
                                <UserRound className="size-3.5 shrink-0" strokeWidth={1.9} />
                                <span className="truncate font-medium">{opt.label}</span>
                              </span>
                              <Badge tone="neutral" size="sm">
                                {t("projectSenderHuman")}
                              </Badge>
                            </button>
                          );
                        })}
                      </div>
                    ) : null}
                  </>
                )}
              </div>
            ) : null}

            <ErrorBar error={sendError} t={t} />

            {selectedMentions.length > 0 ? (
              <div className="mb-2 flex flex-wrap items-center gap-1.5">
                {selectedMentions.map((item) => {
                  const key =
                    item.target.kind === "seat"
                      ? `seat:${item.target.seatId}`
                      : `member:${item.target.memberId}`;
                  return (
                    <Badge
                      key={key}
                      tone={item.target.kind === "seat" ? "enterprise" : "info"}
                      size="sm"
                      className="gap-1 pr-1"
                    >
                      <span>@{item.token}</span>
                      <button
                        type="button"
                        aria-label={`${t("remove")} @${item.token}`}
                        onClick={() =>
                          setSelectedMentions((prev) =>
                            prev.filter(
                              (x) =>
                                (x.target.kind === "seat"
                                  ? `seat:${x.target.seatId}`
                                  : `member:${x.target.memberId}`) !== key,
                            ),
                          )
                        }
                        className="inline-flex size-3.5 items-center justify-center rounded-full hover:bg-[var(--bg-surface-active)] cursor-pointer"
                      >
                        <X className="size-2.5" strokeWidth={2} />
                      </button>
                    </Badge>
                  );
                })}
              </div>
            ) : null}

            <form
              className="flex items-end gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                void handleSend();
              }}
            >
              <IconButton
                label={t("projectMentionTrigger")}
                size="sm"
                variant="secondary"
                disabled={paused}
                data-testid="project-mention-trigger-btn"
                onClick={openMentionPickerManually}
              >
                <AtSign className="size-4" strokeWidth={1.9} />
              </IconButton>
              <Textarea
                ref={textareaRef}
                className="flex-1"
                rows={2}
                aria-label={t("projectChatPlaceholder")}
                placeholder={t("projectChatPlaceholder")}
                value={draft}
                disabled={paused || sending}
                onChange={(e) => {
                  const val = e.target.value;
                  setDraft(val);
                  updateMentionFromCursor(val, e.target.selectionStart ?? val.length);
                }}
                onKeyDown={handleComposerKeyDown}
              />
              <Button
                type="submit"
                variant="primary"
                loading={sending}
                disabled={paused || !draft.trim()}
                leftIcon={<Send className="size-3.5" strokeWidth={1.9} />}
              >
                {t("send")}
              </Button>
            </form>
            <p className="mt-1.5 text-[11.5px] text-[var(--text-tertiary)]">
              {t("projectMentionHint")}
            </p>
          </div>
        </div>
      ) : null}
    </div>
  );
}
