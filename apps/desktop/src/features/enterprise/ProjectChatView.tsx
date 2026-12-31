import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import {
  AlertTriangle,
  ArrowUp,
  AtSign,
  BookMarked,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ClipboardList,
  FolderKanban,
  PackageCheck,
  RotateCcw,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import { Badge, Banner, Button, Card, IconButton, Textarea } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import { translate } from "../../i18n";
import {
  ChatBotAvatar,
  ChatEmptyState,
  ChatLoadingState,
  IdleGapTimestamp,
  MessageBubbleRow,
} from "../chat/ChatTranscript";
import {
  formatIdleGapTimestamp,
  shouldShowIdleGapTimestamp,
  type MessageGroupPosition,
} from "../chat/transcript";
import { generateUuidV4 } from "../../lib/uuid-polyfill";
import { readCachedProjectChat, writeCachedProjectChat } from "../../lib/workspace-cache";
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

export interface ProjectChatViewHandle {
  /** Insert an `@` mention into the composer and focus it (used by ProjectMembersSection). */
  insertMention: (target: ProjectMentionTarget, token: string) => void;
  /** Refresh the project chat timeline and seats (used by ProjectInspector header refresh). */
  refresh: () => void;
}

export interface ProjectChatViewProps {
  project: ProjectSummaryView;
  client: EnterpriseClient;
  /** Session auth scope used to key per-account cached project timelines (matching ChatView). */
  authScope?: string;
  locale: Locale;
  paused: boolean;
  /** Bumps on `enterprise.project.*` / `channel.message.*` SSE events or reconnect. */
  refreshSeq: number;
  /** Current signed-in user ID (used to refine owner review controls when available). */
  currentUserId?: string | null;
  /** Whether the right-side project inspector is currently open (hides the top capsule like regular chats). */
  inspectorOpen?: boolean;
  /** Open the right-side project inspector when clicking the top glass capsule. */
  onOpenInspector?: () => void;
  /** Navigate to the unified Project Spaces & Collaboration center (e.g. from the Authorize banner). */
  onOpenProjectSpaces?: (projectId: string) => void;
  /** Called after saving an accepted delivery into the project knowledge base. */
  onDeliverySavedToKnowledge?: () => void;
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
  canSaveToKnowledge,
  readOnly,
  client,
  t,
  onReviewed,
  onSavedToKnowledge,
}: {
  msg: ProjectMessageView;
  projectId: string;
  canReview: boolean;
  canSaveToKnowledge: boolean;
  readOnly: boolean;
  client: EnterpriseClient;
  t: EntT;
  onReviewed: () => void;
  onSavedToKnowledge?: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [comment, setComment] = useState("");
  const [busyDecision, setBusyDecision] = useState<ProjectDeliverableReviewDecision | null>(null);
  const [reviewError, setReviewError] = useState<unknown>(null);
  const [savingKnowledge, setSavingKnowledge] = useState(false);
  const [savedKnowledge, setSavedKnowledge] = useState(false);
  const [saveKnowledgeError, setSaveKnowledgeError] = useState<unknown>(null);

  const deliveryId = msg.cardRef?.deliveryId ?? readMetaString(msg.metadata, "deliveryId", "delivery_id");
  const title = readMetaString(msg.metadata, "title", "taskTitle") || t("projectDeliveryCard");
  const summary = readMetaString(msg.metadata, "summary", "summaryText") || msg.content;
  const reviewComment = readMetaString(msg.metadata, "comment", "reviewComment");
  const evidence = readMetaEvidence(msg.metadata);
  const targetSeat = msg.mentions.find((m) => m.kind === "seat");
  const normalizedStatus = (msg.cardStatus ?? "").trim().toLowerCase();
  const isReviewableStatus = !TERMINAL_DELIVERY_STATUSES.has(normalizedStatus);
  const isAcceptedStatus =
    normalizedStatus === "accepted" || normalizedStatus === "verified_accepted";
  const showReviewControls = Boolean(deliveryId) && canReview && isReviewableStatus && !readOnly;
  const showSaveToKnowledge =
    Boolean(deliveryId) && canSaveToKnowledge && isAcceptedStatus && !readOnly;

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

  const handleSaveToKnowledge = async () => {
    if (!deliveryId || savingKnowledge) return;
    setSavingKnowledge(true);
    setSaveKnowledgeError(null);
    try {
      await client.saveDeliveryToProjectKnowledge(projectId, deliveryId);
      setSavedKnowledge(true);
      onSavedToKnowledge?.();
    } catch (err) {
      setSaveKnowledgeError(err);
    } finally {
      setSavingKnowledge(false);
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

          {showSaveToKnowledge ? (
            <div
              className="mt-3 space-y-1.5 border-t border-[var(--border-hairline)] pt-2.5"
              data-testid={`delivery-knowledge-actions-${msg.messageId}`}
            >
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="xs"
                  variant="secondary"
                  loading={savingKnowledge}
                  disabled={savingKnowledge}
                  leftIcon={<BookMarked className="size-3.5" strokeWidth={1.9} />}
                  data-testid={`delivery-save-knowledge-${msg.messageId}`}
                  onClick={() => void handleSaveToKnowledge()}
                >
                  {t("projectDeliverySaveToKnowledge")}
                </Button>
                {savedKnowledge ? (
                  <span
                    role="status"
                    data-testid={`delivery-saved-knowledge-${msg.messageId}`}
                    className="text-[12px] font-medium text-[var(--status-success-fg)]"
                  >
                    {t("projectDeliverySavedToKnowledge")}
                  </span>
                ) : null}
              </div>
              <ErrorBar error={saveKnowledgeError} t={t} />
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

/** Primary-bot seats have no local bot profile; this marks their avatar with the primary crown. */
const PRIMARY_SEAT_AVATAR = { isPrimary: true } as BotSummary;

function senderKeyOf(msg: ProjectMessageView): string {
  return `${msg.senderKind}:${msg.senderSeatId ?? msg.senderMemberId}`;
}

function sharesProjectBubbleRun(
  previous: ProjectMessageView | undefined,
  next: ProjectMessageView | undefined,
): boolean {
  if (!previous || !next) return false;
  if (previous.messageType !== "text" || next.messageType !== "text") return false;
  if (senderKeyOf(previous) !== senderKeyOf(next)) return false;
  return !shouldShowIdleGapTimestamp(previous.createdAt, next.createdAt);
}

function groupPositionAt(
  messages: readonly ProjectMessageView[],
  index: number,
): MessageGroupPosition {
  const linksBefore = sharesProjectBubbleRun(messages[index - 1], messages[index]);
  const linksAfter = sharesProjectBubbleRun(messages[index], messages[index + 1]);
  if (linksBefore && linksAfter) return "middle";
  if (linksBefore) return "last";
  if (linksAfter) return "first";
  return "single";
}

/**
 * Project space group chat timeline + composer (Hub Spec 014 Req 5, 6, 6A, 8 / Task 4.4).
 */
export const ProjectChatView = forwardRef<ProjectChatViewHandle, ProjectChatViewProps>(
  function ProjectChatView(
    {
      project,
      client,
      authScope = "default",
      locale,
      paused,
      refreshSeq,
      currentUserId = null,
      inspectorOpen = false,
      onOpenInspector,
      onOpenProjectSpaces,
      onDeliverySavedToKnowledge,
      onChanged,
      onMarkRead,
    },
    ref,
  ) {
  const t = useEntT(locale);
  const currentCacheKey = `${authScope}:${project.projectId}`;
  const cachedSnapshot = useMemo(
    () =>
      authScope !== "default"
        ? readCachedProjectChat(authScope, project.projectId)
        : null,
    [authScope, project.projectId],
  );
  const hasCachedMessages = Boolean(cachedSnapshot && cachedSnapshot.messages.length > 0);
  const [messages, setMessages] = useState<ProjectMessageView[]>(() =>
    hasCachedMessages ? cachedSnapshot!.messages : [],
  );
  const [seats, setSeats] = useState<ProjectSeatView[]>(() =>
    hasCachedMessages ? cachedSnapshot!.seats : [],
  );
  const [participants, setParticipants] = useState<ProjectParticipantView[]>(() =>
    hasCachedMessages ? cachedSnapshot!.participants : [],
  );
  const [dataScopeKey, setDataScopeKey] = useState<string | null>(() =>
    hasCachedMessages ? currentCacheKey : null,
  );
  const [loading, setLoading] = useState(() => !hasCachedMessages);
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  const [hasOlderMessages, setHasOlderMessages] = useState(
    () => hasCachedMessages && cachedSnapshot!.messages[0].sequence > 1,
  );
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
  const lastLoadedSeqRef = useRef(
    hasCachedMessages
      ? cachedSnapshot!.messages.reduce((max, m) => Math.max(max, m.sequence), 0)
      : 0,
  );
  const earliestLoadedSeqRef = useRef<number | null>(
    hasCachedMessages ? cachedSnapshot!.messages[0].sequence : null,
  );
  const lastHandledRefreshSeqRef = useRef(refreshSeq);
  const refreshSeqRef = useRef(refreshSeq);
  refreshSeqRef.current = refreshSeq;
  const onMarkReadRef = useRef(onMarkRead);
  onMarkReadRef.current = onMarkRead;
  const localChannelIdRef = useRef(project.localChannelId);
  localChannelIdRef.current = project.localChannelId;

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
      const scopeKey = `${authScope}:${project.projectId}`;
      if (!opts?.silent) setLoading(true);
      // Refresh seats in parallel without blocking timeline rendering when messages arrive first.
      void client
        .listProjectSeats(project.projectId)
        .then((seatsData) => {
          if (loadGen.current !== gen) return;
          setSeats(seatsData.seats);
          setParticipants(seatsData.participants);
        })
        .catch(() => {
          /* Keep existing seat/participant state on transient seat fetch errors. */
        });
      try {
        const lastSeq = lastLoadedSeqRef.current;
        let incoming: ProjectMessageView[];
        let localChannelId: string | null = null;

        if (mode === "refresh_tail" && lastSeq > 0) {
          // 1. Catch up forward from `lastSeq` first so newer messages are never truncated.
          const forwardRes = await catchUpForward(lastSeq, gen);
          if (loadGen.current !== gen || !forwardRes) return;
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
          const forwardRes = await catchUpForward(lastSeq, gen);
          if (loadGen.current !== gen || !forwardRes) return;
          localChannelId = forwardRes.localChannelId;
          incoming = forwardRes.messages;
        } else {
          const msgRes = await client.listProjectMessages(project.projectId, {
            limit: MESSAGE_PAGE_SIZE,
          });
          if (loadGen.current !== gen) return;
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
        setDataScopeKey(scopeKey);
        setError(null);
        const localCid = localChannelId ?? localChannelIdRef.current;
        if (localCid) onMarkReadRef.current?.(localCid);
      } catch (err) {
        if (loadGen.current === gen) {
          setDataScopeKey(scopeKey);
          setError(err);
        }
      } finally {
        if (loadGen.current === gen) setLoading(false);
      }
    },
    [authScope, catchUpForward, client, project.projectId],
  );
  const loadDataRef = useRef(loadData);
  loadDataRef.current = loadData;

  // Persist non-empty timeline/seats to per-scope cache so switching back avoids loading flicker.
  useEffect(() => {
    if (authScope === "default" || dataScopeKey !== currentCacheKey || messages.length === 0) {
      return;
    }
    writeCachedProjectChat(authScope, {
      projectId: project.projectId,
      messages,
      seats,
      participants,
    });
  }, [authScope, currentCacheKey, dataScopeKey, project.projectId, messages, seats, participants]);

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

  // Reset and hydrate state ONLY when switching projects or auth scope (never on parent re-renders).
  useEffect(() => {
    const scopeKey = `${authScope}:${project.projectId}`;
    const cached =
      authScope !== "default"
        ? readCachedProjectChat(authScope, project.projectId)
        : null;
    setDraft("");
    setSelectedMentions([]);
    setMentionQuery(null);
    setMentionTriggerIndex(null);
    setError(null);
    setSendError(null);
    setLoadingEarlier(false);
    lastHandledRefreshSeqRef.current = refreshSeqRef.current;

    if (cached && cached.messages.length > 0) {
      setMessages(cached.messages);
      setSeats(cached.seats);
      setParticipants(cached.participants);
      setDataScopeKey(scopeKey);
      setLoading(false);
      const maxSeq = cached.messages.reduce((max, m) => Math.max(max, m.sequence), 0);
      lastLoadedSeqRef.current = maxSeq;
      const earliest = cached.messages[0].sequence;
      earliestLoadedSeqRef.current = earliest;
      setHasOlderMessages(earliest > 1);
      void loadDataRef.current({ silent: true, mode: "refresh_tail" });
    } else {
      setMessages([]);
      setSeats([]);
      setParticipants([]);
      setDataScopeKey(null);
      setHasOlderMessages(false);
      lastLoadedSeqRef.current = 0;
      earliestLoadedSeqRef.current = null;
      void loadDataRef.current({ mode: "initial" });
    }
  }, [authScope, project.projectId]);

  // Live incremental refresh on SSE events (`enterprise.project.*`, `channel.message.*`)
  useEffect(() => {
    if (refreshSeq <= 0 || refreshSeq === lastHandledRefreshSeqRef.current) return;
    lastHandledRefreshSeqRef.current = refreshSeq;
    void loadDataRef.current({ silent: true, mode: "incremental" });
  }, [refreshSeq]);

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

  // Human messages posted by the signed-in member render on the right like regular chats.
  const myMemberIds = useMemo(() => {
    const ids = new Set<string>();
    for (const seat of project.mySeats) if (seat.ownerMemberId) ids.add(seat.ownerMemberId);
    if (currentUserId) ids.add(currentUserId);
    return ids;
  }, [project.mySeats, currentUserId]);
  const isMine = useCallback(
    (msg: ProjectMessageView) => msg.senderKind === "HUMAN" && myMemberIds.has(msg.senderMemberId),
    [myMemberIds],
  );

  // Keep the stream padded above the floating composer dock.
  const [dockHeight, setDockHeight] = useState(0);
  const dockObserverRef = useRef<ResizeObserver | null>(null);
  const attachDockRef = useCallback((el: HTMLFormElement | null) => {
    dockObserverRef.current?.disconnect();
    dockObserverRef.current = null;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => setDockHeight(el.offsetHeight));
    observer.observe(el);
    dockObserverRef.current = observer;
  }, []);

  // Stick to the newest message when the tail changes (not when older pages are prepended).
  const lastTailIdRef = useRef<string | null>(null);
  useLayoutEffect(() => {
    const tailId = messages.length > 0 ? messages[messages.length - 1].messageId : null;
    if (tailId === lastTailIdRef.current) return;
    lastTailIdRef.current = tailId;
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages]);

  // Auto-grow the composer textarea, capped at 6 lines by CSS max-height.
  useLayoutEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = "auto";
    const maxHeight = Number.parseFloat(window.getComputedStyle(el).maxHeight);
    const next = el.scrollHeight;
    const capped = Number.isFinite(maxHeight) && maxHeight > 0 ? Math.min(next, maxHeight) : next;
    el.style.height = `${capped}px`;
    el.dataset.overflow = String(Number.isFinite(maxHeight) && next > maxHeight);
  }, [draft]);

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

  useImperativeHandle(
    ref,
    () => ({
      insertMention(target: ProjectMentionTarget, token: string) {
        if (archived || paused) return;
        const insertToken = `@${token} `;
        setDraft((prev) => {
          const needsSpace = prev.length > 0 && !/\s$/.test(prev);
          return `${prev}${needsSpace ? " " : ""}${insertToken}`;
        });
        setSelectedMentions((prev) => {
          const key =
            target.kind === "seat" ? `seat:${target.seatId}` : `member:${target.memberId}`;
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
          return [...prev, { token, target }];
        });
        setMentionTriggerIndex(null);
        setMentionQuery(null);
        window.setTimeout(() => textareaRef.current?.focus(), 0);
      },
      refresh() {
        void loadDataRef.current({ silent: true, mode: "refresh_tail" });
      },
    }),
    [archived, paused],
  );

  const canReviewDelivery = (msg: ProjectMessageView): boolean => {
    if (archived || paused) return false;
    // Never let the delivering party review its own delivery when we can tell
    if (currentUserId && msg.senderMemberId === currentUserId) return false;
    if (msg.senderSeatId && mySeatIdSet.has(msg.senderSeatId)) return false;
    // If the delivery card @-mentions one of my seats, I am the initiating owner
    if (msg.mentions.some((m) => m.kind === "seat" && mySeatIdSet.has(m.seatId))) return true;
    // Or if metadata explicitly identifies me as initiator
    const initiatorId = readMetaString(
      msg.metadata,
      "initiatorMemberId",
      "initiator_member_id",
      "senderMemberId",
      "originInitiatorUserId",
    );
    if (currentUserId && initiatorId && initiatorId === currentUserId) return true;
    if (myMemberIds.size > 0 && initiatorId && myMemberIds.has(initiatorId)) return true;
    // If I own a seat in this project that isn't the sender seat, allow owner review (Hub enforces authority)
    return mySeatIdSet.size > 0;
  };

  /** Strict initiator check for saving an accepted delivery to project knowledge (no fallback). */
  const isDeliveryInitiator = (msg: ProjectMessageView): boolean => {
    if (archived || paused) return false;
    if (currentUserId && msg.senderMemberId === currentUserId) return false;
    if (msg.senderSeatId && mySeatIdSet.has(msg.senderSeatId)) return false;
    if (msg.mentions.some((m) => m.kind === "seat" && mySeatIdSet.has(m.seatId))) return true;
    const initiatorId = readMetaString(
      msg.metadata,
      "initiatorMemberId",
      "initiator_member_id",
      "originInitiatorUserId",
    );
    if (currentUserId && initiatorId && initiatorId === currentUserId) return true;
    if (myMemberIds.size > 0 && initiatorId && myMemberIds.has(initiatorId)) return true;
    return false;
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
      setDataScopeKey(currentCacheKey);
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

  const seatSummary = t("projectSeatsSummary", {
    authorized:
      seats.length > 0
        ? seats.filter((s) => s.status === "AUTHORIZED").length
        : project.authorizedSeatCount,
    total: seats.length > 0 ? seats.length : project.seatCount,
  });
  const capsuleTitle = [seatSummary, project.description?.trim() || null]
    .filter(Boolean)
    .join(" · ");

  const renderMentionOption = (opt: MentionOption) => {
    const flatIdx = mentionOptions.indexOf(opt);
    const active = flatIdx === mentionActiveIdx;
    const isSeat = opt.target.kind === "seat";
    return (
      <button
        key={opt.key}
        type="button"
        role="option"
        aria-selected={active}
        data-testid={`mention-option-${opt.key}`}
        onMouseDown={(e) => e.preventDefault()}
        onPointerMove={() => setMentionActiveIdx(flatIdx)}
        onClick={() => selectMentionOption(opt)}
        className={`w-full flex items-center gap-2.5 rounded-[8px] px-2.5 py-1.5 text-left transition-colors cursor-pointer ${
          active
            ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)]"
            : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
        }`}
      >
        <span className="size-5 shrink-0 grid place-items-center overflow-hidden rounded-full">
          <ChatBotAvatar
            bot={isSeat ? PRIMARY_SEAT_AVATAR : null}
            name={opt.token}
            size={20}
          />
        </span>
        <span className="min-w-0 flex-1">
          <span className="block truncate text-[13px] font-medium leading-[18px] text-[var(--text-primary)]">
            {opt.label}
          </span>
          {opt.subtitle ? (
            <span className="block truncate text-[11px] leading-[15px] text-[var(--text-tertiary)]">
              {opt.subtitle}
            </span>
          ) : null}
        </span>
        {isSeat && opt.status ? (
          <Badge tone={opt.status === "AUTHORIZED" ? "success" : "warning"} size="sm">
            {seatStatusLabel(opt.status, t)}
          </Badge>
        ) : !isSeat ? (
          <Badge tone="neutral" size="sm">
            {t("projectSenderHuman")}
          </Badge>
        ) : null}
      </button>
    );
  };

  const displayedMessages =
    dataScopeKey === currentCacheKey
      ? messages
      : hasCachedMessages
        ? cachedSnapshot!.messages
        : [];
  const isInitialLoading =
    dataScopeKey !== currentCacheKey
      ? !hasCachedMessages
      : loading && messages.length === 0;

  const renderMessage = (msg: ProjectMessageView, index: number) => {
    const prev = displayedMessages[index - 1];
    const showGap = Boolean(msg.createdAt) && shouldShowIdleGapTimestamp(prev?.createdAt, msg.createdAt);
    const gapEl = showGap ? (
      <IdleGapTimestamp
        createdAt={msg.createdAt}
        first={index === 0}
        label={formatIdleGapTimestamp(msg.createdAt, locale, {
          today: translate(locale, "timestampToday"),
          yesterday: translate(locale, "timestampYesterday"),
        })}
      />
    ) : null;

    if (msg.messageType === "system") {
      return (
        <div key={msg.messageId}>
          {gapEl}
          <div
            data-testid={`project-msg-${msg.messageId}`}
            data-sender-kind={msg.senderKind}
            data-message-type={msg.messageType}
            className="py-1 text-center text-body-sm text-[var(--text-tertiary)]"
          >
            {msg.content}
          </div>
        </div>
      );
    }

    if (msg.messageType === "decision_request") {
      return (
        <div key={msg.messageId}>
          {gapEl}
          <div
            data-testid={`project-msg-${msg.messageId}`}
            data-sender-kind={msg.senderKind}
            data-message-type={msg.messageType}
          >
            <DecisionRequestCardBlock msg={msg} allMessagesById={messagesById} t={t} />
          </div>
        </div>
      );
    }

    const mine = isMine(msg);
    const from = mine ? "user" : "assistant";
    const isCard = msg.messageType === "task_card" || msg.messageType === "delivery_card";
    const position = groupPositionAt(displayedMessages, index);
    const isBot = msg.senderKind === "PRIMARY_BOT";
    const senderName =
      isBot && msg.ownerDisplay ? `${msg.senderDisplay} · ${msg.ownerDisplay}` : msg.senderDisplay;
    const card =
      msg.messageType === "task_card" ? (
        <TaskCardBlock msg={msg} t={t} />
      ) : msg.messageType === "delivery_card" ? (
        <DeliveryCardBlock
          msg={msg}
          projectId={project.projectId}
          canReview={canReviewDelivery(msg)}
          canSaveToKnowledge={isDeliveryInitiator(msg)}
          readOnly={archived || paused}
          client={client}
          t={t}
          onReviewed={() => {
            void loadData({ silent: true, mode: "refresh_tail" });
            onChanged?.();
          }}
          onSavedToKnowledge={() => {
            onDeliverySavedToKnowledge?.();
            onChanged?.();
          }}
        />
      ) : null;

    return (
      <div key={msg.messageId}>
        {gapEl}
        <MessageBubbleRow
          from={from}
          groupPosition={position}
          gutter={
            mine
              ? null
              : {
                  kind: "group",
                  bot: isBot ? PRIMARY_SEAT_AVATAR : undefined,
                  name: senderName || msg.senderMemberId,
                }
          }
          data-testid={`project-msg-${msg.messageId}`}
          data-sender-kind={msg.senderKind}
          data-message-type={msg.messageType}
          className={mine ? undefined : "bs-chat-bot-message"}
          bubble={
            isCard ? null : (
              <div className="whitespace-pre-wrap break-words">
                {renderContentWithMentions(msg.content)}
              </div>
            )
          }
          timestamp={
            !mine && msg.createdAt
              ? { createdAt: msg.createdAt, label: formatTime(msg.createdAt, locale) }
              : null
          }
          footer={
            card ? (
              <div className="w-full">{card}</div>
            ) : msg.pairRound?.final ? (
              <Badge tone="warning" size="sm">
                {t("projectPairFinalRound", {
                  current: msg.pairRound.current,
                  limit: msg.pairRound.limit,
                })}
              </Badge>
            ) : null
          }
        />
      </div>
    );
  };

  const banners =
    needsAuthorization || archived || Boolean(error) || Boolean(sendError) ? (
      <div className="max-w-[var(--bs-chat-max,760px)] mx-auto pointer-events-auto space-y-2">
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
        <ErrorBar error={sendError} t={t} />
      </div>
    ) : null;

  return (
    <div
      data-testid={`project-chat-view-${project.projectId}`}
      className="relative flex h-full min-h-0 flex-1 flex-col"
    >
      {/* Floating glass capsule: hidden while the right inspector is open, matching regular group chats. */}
      {!inspectorOpen ? (
        <div className="bs-side-chat-header" data-testid="project-chat-header">
          <button
            type="button"
            data-testid="project-chat-capsule"
            title={capsuleTitle}
            aria-label={`${project.name} · ${t("projectTag")}`}
            aria-expanded={inspectorOpen}
            disabled={!onOpenInspector && !onOpenProjectSpaces}
            onClick={() => {
              if (onOpenInspector) {
                onOpenInspector();
              } else {
                onOpenProjectSpaces?.(project.projectId);
              }
            }}
            className="bs-side-chat-title-pill bs-glass-capsule cursor-pointer disabled:cursor-default"
          >
            <span
              className="inline-flex size-[26px] shrink-0 items-center justify-center rounded-[8px]"
              style={{
                background: "var(--status-enterprise-bg)",
                color: "var(--status-enterprise-fg)",
              }}
              aria-hidden="true"
            >
              <FolderKanban size={14} strokeWidth={1.9} />
            </span>
            <span className="min-w-0 truncate text-body-sm font-medium text-[var(--text-primary)]">
              {project.name}
            </span>
            <Badge tone="enterprise" size="sm">
              {t("projectTag")}
            </Badge>
          </button>
        </div>
      ) : null}

      {/* Message stream (full-bleed under the floating glass composer, same as regular chats) */}
      <div
        ref={scrollRef}
        data-testid="project-chat-timeline"
        className="flex-1 min-h-0 overflow-x-hidden overflow-y-auto overscroll-contain px-5 pt-14 pb-28 bs-scroll-fade-top"
        style={dockHeight ? { paddingBottom: dockHeight + 24 } : undefined}
        aria-live="polite"
      >
        <div data-chat-column="" className="max-w-[var(--bs-chat-max,760px)] mx-auto space-y-5">
          {hasOlderMessages ? (
            <div className="flex justify-center">
              <Button
                size="xs"
                variant="ghost"
                pill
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

          {isInitialLoading ? (
            <ChatLoadingState label={translate(locale, "chatLoading")} />
          ) : displayedMessages.length === 0 ? (
            <ChatEmptyState title={project.name} hint={t("projectMentionHint")} />
          ) : (
            <div className="bs-transcript" data-testid="project-chat-transcript">
              {displayedMessages.map((msg, index) => renderMessage(msg, index))}
            </div>
          )}
        </div>
      </div>

      {/* Floating liquid-glass composer (hidden when archived; banners still float above) */}
      <form
        ref={attachDockRef}
        className="bs-chat-composer-dock space-y-2"
        onSubmit={(e) => {
          e.preventDefault();
          void handleSend();
        }}
      >
        {banners}
        {!archived ? (
          <div className="max-w-[var(--bs-chat-max,760px)] mx-auto bs-composer-glass px-3.5 py-2 space-y-2">
            {mentionQuery !== null ? (
              <div
                role="listbox"
                aria-label={t("projectMentionTrigger")}
                data-testid="project-mention-picker"
                className="bs-mention-popover bs-glass-overlay"
              >
                {mentionOptions.length === 0 ? (
                  <div className="px-3 py-2.5 text-body-sm text-[var(--text-tertiary)]">
                    {t("projectMentionEmpty")}
                  </div>
                ) : (
                  <div className="max-h-[268px] overflow-y-auto p-1.5 space-y-0.5">
                    {seatMentionOptions.length > 0 ? (
                      <div className="bs-menu-label">{t("projectMentionSeatsGroup")}</div>
                    ) : null}
                    {seatMentionOptions.map(renderMentionOption)}
                    {participantMentionOptions.length > 0 ? (
                      <div className="bs-menu-label">{t("projectMentionParticipantsGroup")}</div>
                    ) : null}
                    {participantMentionOptions.map(renderMentionOption)}
                  </div>
                )}
              </div>
            ) : null}

            <div className="flex items-end gap-2">
              <IconButton
                label={t("projectMentionTrigger")}
                size="sm"
                disabled={paused}
                data-testid="project-mention-trigger-btn"
                onMouseDown={(e) => e.preventDefault()}
                onClick={openMentionPickerManually}
              >
                <AtSign strokeWidth={1.75} />
              </IconButton>
              <textarea
                ref={textareaRef}
                rows={1}
                aria-label={t("projectChatPlaceholder")}
                placeholder={t("projectChatPlaceholder")}
                title={t("projectMentionHint")}
                value={draft}
                disabled={paused || sending}
                onChange={(e) => {
                  const val = e.target.value;
                  setDraft(val);
                  updateMentionFromCursor(val, e.target.selectionStart ?? val.length);
                }}
                onKeyDown={handleComposerKeyDown}
                className="bs-composer-textarea flex-1 min-w-0 text-body text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none disabled:cursor-not-allowed"
              />
              <IconButton
                type="submit"
                label={t("send")}
                variant="primary"
                size="md"
                pill
                loading={sending}
                disabled={paused || sending || !draft.trim()}
              >
                <ArrowUp strokeWidth={2} />
              </IconButton>
            </div>
          </div>
        ) : null}
      </form>
    </div>
  );
});
