// Transcript UI primitives for BotSeat desktop chat: grouped message bubbles,
// live thinking indicators, multi-bot group presence, and A2A exchange drawers.
import {
  type AnimationEvent,
  type CSSProperties,
  type HTMLAttributes,
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useState,
} from "react";
import { ArrowLeftRight, ChevronDown, ChevronRight, LockKeyhole, MessageSquare, Mic, Users } from "lucide-react";
import { BotAvatar, PrimaryBotCrownBadge, botToneVar } from "../../components/brand/BotAvatar";
import { robotPalette } from "../../components/brand/robotLooks";
import { Spinner } from "../../components/ui";
import { tVoice, tVoiceVars } from "../../i18n/voice";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type { BotSummary, ChatMessage } from "../../lib/types";
import {
  activityElapsedLabel,
  groupSenderColors,
  type GroupActivity,
  type MessageGroupPosition,
} from "./transcript";
import { useStickToBottom } from "./useStickToBottom";

const READER_AVATAR_PX = 18;
const READER_STRIDE_PX = 22;
const READER_EXIT_MS = 160;
const READER_STAGGER_MS = 45;
const WORKER_ROTATE_MS = 2000;
const WORKER_EXIT_MS = 140;

// ---------------------------------------------------------------------------
// Avatars
// ---------------------------------------------------------------------------

export function ChatBotAvatar({
  bot,
  name,
  size,
  thinking = false,
}: {
  bot?: Pick<BotSummary, "icon" | "color" | "avatarUrl" | "isPrimary"> | null;
  name: string;
  size: number;
  thinking?: boolean;
}) {
  return (
    <span
      className="bs-chat-avatar relative"
      data-thinking={thinking || undefined}
      style={{ width: size, height: size }}
    >
      <BotAvatar
        icon={bot?.icon}
        color={bot?.color}
        avatarUrl={bot?.avatarUrl}
        fallbackName={name}
        size={size}
        mode={thinking ? "thinking" : "still"}
      >
        <span
          className="bs-chat-avatar-fallback"
          style={{
            width: size,
            height: size,
            fontSize: Math.max(9, Math.round(size * 0.46)),
            background: botToneVar(bot?.color),
          }}
        >
          {name.slice(0, 1).toUpperCase()}
        </span>
      </BotAvatar>
      {bot?.isPrimary && size >= 20 && <PrimaryBotCrownBadge size="sm" />}
    </span>
  );
}

// ---------------------------------------------------------------------------
// Thinking visibility lifecycle & caption ticker
// ---------------------------------------------------------------------------

export type ThinkingPhase = "hidden" | "visible" | "exiting";

export function useThinkingPresence(active: boolean, exitMs: number): ThinkingPhase {
  const [lifecycle, setLifecycle] = useState<ThinkingPhase>(() => (active ? "visible" : "hidden"));

  useEffect(() => {
    setLifecycle((prev) => {
      if (active) return "visible";
      return prev === "visible" ? "exiting" : prev;
    });
  }, [active]);

  useEffect(() => {
    if (lifecycle !== "exiting") return undefined;
    const handle = window.setTimeout(() => {
      setLifecycle((prev) => (prev === "exiting" ? "hidden" : prev));
    }, exitMs);
    return () => window.clearTimeout(handle);
  }, [exitMs, lifecycle]);

  return active ? "visible" : lifecycle;
}

interface CaptionSnapshot {
  text: string;
  since: number;
  previous: string | null;
}

function useTickClock(periodMs: number, active: boolean): number {
  const [tickMs, setTickMs] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return undefined;
    const id = window.setInterval(() => setTickMs(Date.now()), periodMs);
    return () => window.clearInterval(id);
  }, [active, periodMs]);
  return tickMs;
}

/** Rate-limits rapid activity caption changes and animates transitions in group chats. */
export function ThinkingCaption({ text, group = false }: { text: string; group?: boolean }) {
  const [snapshot, setSnapshot] = useState<CaptionSnapshot>(() => ({
    text,
    since: Date.now(),
    previous: null,
  }));
  const currentMs = useTickClock(60_000, !group);
  const minHoldMs = group ? 1_200 : 800;

  useEffect(() => {
    if (snapshot.text === text) return undefined;
    const commitNext = () => {
      const ts = Date.now();
      setSnapshot((prev) => {
        if (prev.text === text || ts - prev.since < minHoldMs) return prev;
        return { text, since: ts, previous: prev.text };
      });
    };
    const waitMs = snapshot.since + minHoldMs - Date.now();
    if (waitMs <= 0) {
      commitNext();
      return undefined;
    }
    const handle = window.setTimeout(commitNext, waitMs);
    return () => window.clearTimeout(handle);
  }, [minHoldMs, snapshot, text]);

  const elapsedText = group ? null : activityElapsedLabel(snapshot.since, currentMs);

  return (
    <span className="bs-thinking-label" data-group={group || undefined}>
      <span
        className="bs-activity-caption"
        key={snapshot.since}
        data-changed={snapshot.previous !== null || undefined}
      >
        {group && snapshot.previous && (
          <span aria-hidden="true" className="bs-activity-previous">
            {snapshot.previous}
          </span>
        )}
        <span className="bs-activity-current">
          <span className="bs-activity-shimmer">{snapshot.text}</span>
        </span>
      </span>
      {elapsedText && <span className="bs-activity-elapsed">{elapsedText}</span>}
    </span>
  );
}

// ---------------------------------------------------------------------------
// Group activity strip (rotating worker avatar + reader cluster)
// ---------------------------------------------------------------------------

interface ReaderSlot {
  bot: BotSummary;
  exiting: boolean;
  entryOrder: number;
}

function reconcileReaderSlots(
  prev: readonly ReaderSlot[],
  readers: readonly BotSummary[],
): ReaderSlot[] | null {
  const liveById = new Map(readers.map((b) => [b.id, b]));
  const existingIds = new Set(prev.map((slot) => slot.bot.id));

  const needsSync =
    readers.some((b) => !prev.some((slot) => slot.bot.id === b.id && !slot.exiting)) ||
    prev.some((slot) => slot.exiting === liveById.has(slot.bot.id));
  if (!needsSync) return null;

  const updated: ReaderSlot[] = prev.map((slot) => {
    const fresh = liveById.get(slot.bot.id);
    return {
      ...slot,
      bot: fresh ?? slot.bot,
      exiting: fresh === undefined,
    };
  });

  let order = 0;
  for (const bot of readers) {
    if (!existingIds.has(bot.id)) {
      updated.push({ bot, entryOrder: order++, exiting: false });
    }
  }
  return updated;
}

function GroupReaders({ readers }: { readers: BotSummary[] }) {
  const [slots, setSlots] = useState<ReaderSlot[]>(() =>
    readers.map((bot, idx) => ({ bot, entryOrder: idx, exiting: false })),
  );

  const reconciled = reconcileReaderSlots(slots, readers);
  if (reconciled) {
    setSlots(reconciled);
  }

  useEffect(() => {
    if (!slots.some((slot) => slot.exiting)) return undefined;
    const handle = window.setTimeout(() => {
      setSlots((prev) => prev.filter((slot) => !slot.exiting));
    }, READER_EXIT_MS);
    return () => window.clearTimeout(handle);
  }, [slots]);

  if (slots.length === 0) return null;

  const clusterWidth =
    readers.length > 0 ? READER_AVATAR_PX + (readers.length - 1) * READER_STRIDE_PX : 0;
  let activeOffsetIdx = 0;

  return (
    <span
      className="bs-group-reader-cluster"
      data-reading-count={readers.length}
      style={{ width: clusterWidth }}
    >
      {slots.map((slot, idx) => {
        const shiftPx = activeOffsetIdx * READER_STRIDE_PX;
        if (!slot.exiting) activeOffsetIdx += 1;
        const enterDelay = slot.exiting ? "0ms" : `${slot.entryOrder * READER_STAGGER_MS}ms`;
        const stackLayer = slots.length - idx;
        return (
          <span
            key={slot.bot.id}
            className="bs-group-reader-seat"
            data-reader-id={slot.bot.id}
            data-departing={slot.exiting || undefined}
            style={{ transform: `translateX(${shiftPx}px)`, zIndex: stackLayer }}
          >
            <span className="bs-group-reader-disc" style={{ animationDelay: enterDelay }}>
              <span
                className="bs-group-reader-breathe"
                style={{ animationDelay: `${idx * -400}ms` }}
              >
                <ChatBotAvatar bot={slot.bot} name={slot.bot.name} size={READER_AVATAR_PX} />
              </span>
            </span>
          </span>
        );
      })}
    </span>
  );
}

interface WorkerPresenceState {
  list: BotSummary[];
  entering: boolean;
  exiting: boolean;
}

export function GroupActivityContent({ activity }: { activity: GroupActivity }) {
  const { workers, readers, typing, text } = activity;
  const [rotationIdx, setRotationIdx] = useState(0);
  const [workerPresence, setWorkerPresence] = useState<WorkerPresenceState>({
    list: workers,
    entering: false,
    exiting: false,
  });

  const hasLiveWorkers = workers.length > 0;
  if (hasLiveWorkers && (workers !== workerPresence.list || workerPresence.exiting)) {
    const shouldAnimateEnter =
      workerPresence.entering || workerPresence.list.length === 0 || workerPresence.exiting;
    setWorkerPresence({
      list: workers,
      entering: shouldAnimateEnter,
      exiting: false,
    });
  } else if (!hasLiveWorkers && workerPresence.list.length > 0 && !workerPresence.exiting) {
    setWorkerPresence((prev) => ({ ...prev, exiting: true }));
  }

  useEffect(() => {
    if (workers.length < 2) return undefined;
    const handle = window.setInterval(() => {
      setRotationIdx((prev) => prev + 1);
    }, WORKER_ROTATE_MS);
    return () => window.clearInterval(handle);
  }, [workers.length]);

  useEffect(() => {
    if (!workerPresence.exiting) return undefined;
    const handle = window.setTimeout(() => {
      setWorkerPresence({ list: [], entering: false, exiting: false });
    }, WORKER_EXIT_MS);
    return () => window.clearTimeout(handle);
  }, [workerPresence.exiting]);

  const displayedWorkers = hasLiveWorkers ? workers : workerPresence.list;
  const featuredBot =
    displayedWorkers.length > 0
      ? displayedWorkers[rotationIdx % displayedWorkers.length]
      : undefined;

  return (
    <>
      <span className="bs-group-activity-mark-seat" data-present={hasLiveWorkers || undefined}>
        {featuredBot && (
          <span
            className="bs-group-activity-mark"
            data-departing={!hasLiveWorkers || undefined}
            data-arriving={workerPresence.entering || undefined}
            data-composing={typing || undefined}
            data-activity-bot-id={featuredBot.id}
            onAnimationEnd={(ev) => {
              if (
                ev.target === ev.currentTarget &&
                ev.animationName === "bs-group-participant-enter"
              ) {
                setWorkerPresence((prev) => ({ ...prev, entering: false }));
              }
            }}
          >
            <ChatBotAvatar bot={featuredBot} name={featuredBot.name} size={22} thinking />
          </span>
        )}
      </span>
      <span
        className="bs-group-activity-tail"
        data-has-mark={displayedWorkers.length > 0 || undefined}
      >
        <GroupReaders readers={readers} />
        <ThinkingCaption text={text} group />
      </span>
    </>
  );
}

export function BotThinkingSlot({
  bot,
  phase,
  text,
  group = false,
  groupActivity,
  groupStart = false,
  onOpen,
  openLabel,
}: {
  bot?: BotSummary;
  phase: ThinkingPhase;
  text: string;
  group?: boolean;
  groupActivity?: GroupActivity;
  groupStart?: boolean;
  /** When set, clicking the status row opens the bot's tool-call log. */
  onOpen?: () => void;
  openLabel?: string;
}) {
  const mounted = phase !== "hidden";
  const body = groupActivity ? (
    <GroupActivityContent activity={groupActivity} />
  ) : (
    <>
      <ChatBotAvatar bot={bot} name={bot?.name ?? "B"} size={22} thinking />
      <ThinkingCaption text={text} />
    </>
  );
  return (
    <div
      aria-hidden={!mounted}
      className={cn("bs-bot-thinking-slot", groupStart && "mt-3")}
      data-active={phase === "visible" || undefined}
      data-testid="bot-thinking-slot"
      data-phase={phase}
    >
      {mounted ? (
        <div
          aria-label={group ? text : `${bot?.name ?? ""}: ${text}`}
          aria-hidden={phase === "exiting" || undefined}
          className={cn("bs-bot-thinking-content", group && "bs-group-activity-content")}
          data-exiting={phase === "exiting" || undefined}
          role="status"
        >
          {onOpen ? (
            <button
              type="button"
              className="bs-bot-thinking-open"
              aria-label={
                openLabel
                  ? `${group ? text : `${bot?.name ?? ""}: ${text}`} · ${openLabel}`
                  : undefined
              }
              title={openLabel}
              data-testid="bot-thinking-open"
              onClick={onOpen}
            >
              {body}
              <ChevronRight className="bs-bot-thinking-open-icon" strokeWidth={1.8} />
            </button>
          ) : (
            body
          )}
        </div>
      ) : null}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Idle-gap timestamp & sender heading
// ---------------------------------------------------------------------------

export function IdleGapTimestamp({
  createdAt,
  label,
  first,
}: {
  createdAt: string;
  label: string;
  first: boolean;
}) {
  return (
    <div className={cn("flex justify-center", first ? "pb-3 pt-[26.5px]" : "pb-3.5 pt-5")}>
      <time className="bs-idle-gap-time" dateTime={createdAt}>
        {label}
      </time>
    </div>
  );
}

interface TranscriptSender {
  kind?: "group" | "exchange";
  bot?: BotSummary;
  name: string;
}

export function TranscriptSenderName({ kind, bot, name }: TranscriptSender) {
  const [lightTone, darkTone] = groupSenderColors(bot?.color);
  const toneVars: CSSProperties = {
    ["--sender-light" as string]: lightTone,
    ["--sender-dark" as string]: darkTone,
  };
  const nameTag = (
    <span className="bs-group-sender-name" data-message-agent-name="" style={toneVars}>
      {name}
    </span>
  );
  if (kind === "exchange") return nameTag;
  return (
    <div className="bs-group-sender">
      <ChatBotAvatar bot={bot} name={name} size={22} />
      {nameTag}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Bubble row
// ---------------------------------------------------------------------------

export interface MessageBubbleRowProps extends Omit<HTMLAttributes<HTMLDivElement>, "children"> {
  from: "user" | "assistant" | "system";
  groupPosition: MessageGroupPosition;
  /** Group chats pair the avatar with the sender name. Exchanges keep it on the last bubble. */
  gutter?: TranscriptSender | null;
  /** Text bubble; omitted when a message carries only attachments. */
  bubble?: ReactNode;
  /** Attachments stacked above the bubble, outside its background (photos, file cards). */
  attachments?: ReactNode;
  /** Combines image attachments into the bubble while keeping non-image file cards above it. */
  renderAttachmentsWithBubble?: (renderBubble: (media?: ReactNode) => ReactNode) => ReactNode;
  /** Hover actions placed beside user/system bubbles, or bottom action bar for assistant messages. */
  actions?: ReactNode;
  /** Subtle timestamp rendered in the assistant bottom action bar. */
  timestamp?: { createdAt: string; label: string; title?: string } | null;
  /** Persistent status indicator placed beside the bubble (e.g. in-flight spinner). */
  status?: ReactNode;
  /** Content rendered above the bubble (reply preview). */
  header?: ReactNode;
  /** Content rendered below the bubble (cards, attachments, receipts). */
  footer?: ReactNode;
  bubbleTestId?: string;
  bubbleClassName?: string;
  bubbleProps?: HTMLAttributes<HTMLDivElement> & Record<`data-${string}`, string | undefined>;
  entering?: boolean;
}

export function MessageBubbleRow({
  from,
  groupPosition,
  gutter,
  bubble,
  attachments,
  renderAttachmentsWithBubble,
  actions,
  timestamp,
  status,
  header,
  footer,
  bubbleTestId,
  bubbleClassName,
  bubbleProps,
  entering = false,
  className,
  ...rest
}: MessageBubbleRowProps) {
  const [enter, setEnter] = useState(entering);
  useLayoutEffect(() => {
    if (entering) setEnter(true);
  }, [entering]);
  const startsGroup = groupPosition === "single" || groupPosition === "first";
  const endsGroup = groupPosition === "single" || groupPosition === "last";
  const hasBubbleContent =
    (bubble !== null && bubble !== undefined && bubble !== false && bubble !== "") ||
    (!attachments && !renderAttachmentsWithBubble && !footer);
  const hasBodyContent = Boolean(renderAttachmentsWithBubble || attachments || hasBubbleContent);
  const isAttachmentOnly = !hasBubbleContent && Boolean(attachments);
  const isAssistant = from === "assistant";
  const statusEl = status ? (
    <div className="bs-message-status" data-role={from}>
      {status}
    </div>
  ) : null;
  const sideActionsEl = !isAssistant && actions ? (
    <div className="bs-message-actions" data-role={from}>
      {actions}
    </div>
  ) : null;
  const hasTimestamp = Boolean(timestamp?.label);
  const assistantActionsEl =
    isAssistant && (actions || hasTimestamp) ? (
      <div className="bs-message-actions" data-role="assistant" data-testid="assistant-message-actions">
        {actions}
        {hasTimestamp && timestamp ? (
          <time
            className="bs-message-action-time"
            dateTime={timestamp.createdAt}
            title={timestamp.title}
          >
            {timestamp.label}
          </time>
        ) : null}
      </div>
    ) : null;
  const renderBubbleEl = (media?: ReactNode) => {
    const bubbleEl = (
      <div
        data-testid={bubbleTestId}
        className={cn("bs-message-bubble", bubbleClassName)}
        data-role={from}
        data-group-position={groupPosition}
        data-has-media={media ? "true" : undefined}
        {...bubbleProps}
      >
        {media ? (
          <>
            <div className="bs-message-bubble-media" data-message-bubble-media="">
              {media}
            </div>
            <div className="bs-message-bubble-caption">{bubble}</div>
          </>
        ) : (
          bubble
        )}
      </div>
    );
    if (!renderAttachmentsWithBubble) return bubbleEl;
    return (
      <div className="bs-message-bubble-anchor">
        {bubbleEl}
        {statusEl}
        {sideActionsEl}
      </div>
    );
  };
  return (
    <div
      className={cn("bs-message-row group/message", className)}
      data-role={from}
      data-group-start={startsGroup ? "true" : undefined}
      data-attachment-only={isAttachmentOnly ? "true" : undefined}
      data-group-author={gutter ? "" : undefined}
      data-enter={enter ? "new" : undefined}
      onAnimationEnd={(event: AnimationEvent<HTMLDivElement>) => {
        if (event.animationName.startsWith("bs-message-row-enter")) setEnter(false);
      }}
      {...rest}
    >
      <div className="bs-message-row-content" data-role={from}>
        {gutter && startsGroup && <TranscriptSenderName {...gutter} />}
        {header}
        {hasBodyContent && (
          <div className={cn("bs-message-body", from === "user" ? "justify-end" : "justify-start")}>
            {gutter && (
              <div className="bs-message-gutter" data-message-agent-gutter="">
                {gutter.kind === "exchange" && endsGroup && (
                  <ChatBotAvatar bot={gutter.bot} name={gutter.name} size={22} />
                )}
              </div>
            )}
            <div
              className={cn("flex min-w-0 flex-1", from === "user" ? "justify-end" : "justify-start")}
            >
              <div
                className="bs-message-with-actions"
                data-role={from}
                data-group-position={groupPosition}
              >
                {renderAttachmentsWithBubble ? (
                  renderAttachmentsWithBubble(renderBubbleEl)
                ) : (
                  <>
                    {attachments && (
                      <div className="bs-message-attachments" data-role={from}>
                        {attachments}
                      </div>
                    )}
                    {hasBubbleContent ? renderBubbleEl() : null}
                    {statusEl}
                    {sideActionsEl}
                  </>
                )}
              </div>
            </div>
          </div>
        )}
        {footer && <div className="bs-message-footer">{footer}</div>}
        {assistantActionsEl}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Agent-to-agent activity row + exchange sheet
// ---------------------------------------------------------------------------

export function A2AActivityRow({
  count,
  direction,
  peer,
  peerName,
  onOpen,
  labels,
}: {
  count: number;
  direction?: "incoming" | "outgoing";
  peer?: BotSummary;
  peerName: string;
  onOpen?: () => void;
  labels: { from: string; messaged: string; messagesWith: string; open: string };
}) {
  const name = peer?.name ?? peerName;
  const peerContent = (
    <>
      <ChatBotAvatar bot={peer} name={name} size={16} />
      <span className="truncate">{name}</span>
    </>
  );
  return (
    <div className="bs-a2a-activity" data-a2a-activity="" data-testid="a2a-activity-row">
      <span className="leading-5">
        {count === 1 && direction
          ? direction === "incoming"
            ? labels.from
            : labels.messaged
          : labels.messagesWith}
      </span>
      {onOpen ? (
        <button
          type="button"
          aria-label={labels.open}
          className="bs-a2a-peer-pill"
          data-a2a-peer-pill=""
          onClick={onOpen}
        >
          {peerContent}
        </button>
      ) : (
        <span className="bs-a2a-peer-pill" data-a2a-peer-pill="">
          {peerContent}
        </span>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Collapsed realtime voice conversation card (OutcomeGo parity)
// ---------------------------------------------------------------------------

export function VoiceConversationCard({
  botName,
  botsById,
  messages,
  locale,
}: {
  botName: string;
  botsById?: ReadonlyMap<string, BotSummary>;
  messages: ChatMessage[];
  locale: Locale;
}) {
  const [open, setOpen] = useState(false);
  const first = messages[0];
  const last = messages[messages.length - 1];
  const preview =
    messages.find((message) => message.senderKind === "user")?.content.trim() ??
    first?.content.trim() ??
    "";
  const minutes =
    first && last
      ? Math.max(
          1,
          Math.round(
            (new Date(last.createdAt).getTime() - new Date(first.createdAt).getTime()) / 60_000,
          ),
        )
      : 1;
  const summaryLabel = tVoiceVars(
    locale,
    messages.length === 1 ? "voiceCardSummaryOne" : "voiceCardSummaryMany",
    { count: messages.length, minutes },
  );

  return (
    <div
      className="mx-auto my-1.5 w-full max-w-[var(--chat-measure,680px)]"
      data-voice-conversation=""
      data-testid="voice-conversation-card"
    >
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        className="flex w-full items-center gap-2 rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2 text-left text-[13px] text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-surface-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--accent-ring)]"
      >
        <Mic aria-hidden="true" className="size-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
        <span className="shrink-0 font-medium text-[var(--text-secondary)]">{summaryLabel}</span>
        <span
          className="min-w-0 flex-1 truncate text-right text-[12px] italic text-[var(--text-tertiary)]"
          data-voice-preview=""
          title={open ? undefined : preview}
        >
          {open ? "" : preview}
        </span>
        <ChevronDown
          aria-hidden="true"
          className={cn(
            "size-4 shrink-0 text-[var(--text-tertiary)] transition-transform",
            open && "rotate-180",
          )}
          strokeWidth={1.75}
        />
      </button>
      {open && (
        <ol
          className="mt-1.5 space-y-2 rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/60 px-3.5 py-2.5 text-[13px]"
          data-voice-transcript=""
        >
          {messages.map((message) => {
            const isUser = message.senderKind === "user";
            const speaker = isUser
              ? tVoice(locale, "lvYou")
              : (message.senderBotId ? botsById?.get(message.senderBotId)?.name : undefined) ??
                botName;
            return (
              <li key={message.id} className="flex items-baseline gap-2 leading-5">
                <span
                  className={cn(
                    "shrink-0 text-[11.5px] font-medium",
                    isUser ? "text-[var(--accent)]" : "text-[var(--text-tertiary)]",
                  )}
                >
                  {speaker}
                </span>
                <span className="min-w-0 flex-1 whitespace-pre-wrap break-words text-[var(--text-primary)]">
                  {message.content}
                </span>
              </li>
            );
          })}
        </ol>
      )}
    </div>
  );
}

export type A2AExchangePhase = "entering" | "open" | "exiting";

export function A2AExchangeSheet({
  phase,
  label,
  self,
  peer,
  viewOnlyLabel,
  closeLabel,
  onClose,
  onAnimationEnd,
  scrollContentKey,
  children,
}: {
  phase: A2AExchangePhase;
  label: string;
  self: { bot?: BotSummary; name: string };
  peer: { bot?: BotSummary; name: string };
  viewOnlyLabel: string;
  closeLabel: string;
  onClose: () => void;
  onAnimationEnd: () => void;
  scrollContentKey?: string | number;
  children: ReactNode;
}) {
  const stickToBottom = useStickToBottom();
  const { scrollToBottom, follow } = stickToBottom;

  // Jump immediately to the latest messages when the exchange sheet opens.
  useLayoutEffect(() => {
    scrollToBottom(true);
  }, [scrollToBottom]);

  // Also jump to the bottom if the same peer exchange is reopened mid-exit.
  useLayoutEffect(() => {
    if (phase === "entering") {
      scrollToBottom(true);
    }
  }, [phase, scrollToBottom]);

  // Follow newly arriving exchange messages only while the reader stays at the bottom.
  useLayoutEffect(() => {
    if (scrollContentKey === undefined) return;
    follow();
  }, [follow, scrollContentKey]);

  useEffect(() => {
    if (!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    const frame = window.requestAnimationFrame(onAnimationEnd);
    return () => window.cancelAnimationFrame(frame);
  }, [onAnimationEnd, phase]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div
      aria-label={label}
      className="bs-a2a-exchange-layer"
      data-state={phase}
      data-testid="a2a-exchange-sheet"
      role="region"
    >
      <div
        className="bs-a2a-exchange-sheet"
        data-state={phase}
        onAnimationEnd={(event) => {
          if (event.target === event.currentTarget) onAnimationEnd();
        }}
      >
        <header className="bs-a2a-exchange-header">
          <div
            className="inline-flex min-w-max items-center gap-1.5 whitespace-nowrap"
            data-a2a-header-pair=""
          >
            <ChatBotAvatar bot={self.bot} name={self.name} size={16} />
            <span className="ml-0.5 text-[13px] font-medium text-[var(--text-primary)]">
              {self.name}
            </span>
            <span className="bs-a2a-exchange-header-tail" data-state={phase}>
              <ArrowLeftRight className="size-3.5 shrink-0 text-[var(--text-tertiary)]" />
              <ChatBotAvatar bot={peer.bot} name={peer.name} size={16} />
              <span className="ml-0.5 text-[13px] font-medium text-[var(--text-primary)]">
                {peer.name}
              </span>
            </span>
          </div>
        </header>
        <div
          ref={stickToBottom.scrollRef}
          className="bs-a2a-exchange-scroll"
          data-testid="a2a-exchange-scroll"
          onScroll={stickToBottom.onScroll}
        >
          <div ref={stickToBottom.contentRef}>{children}</div>
        </div>
        <div className="bs-a2a-exchange-footer">
          <div className="flex items-center justify-center gap-2 text-xs text-[var(--text-tertiary)]">
            <LockKeyhole className="size-3.5" />
            <span>{viewOnlyLabel}</span>
            <button type="button" className="bs-a2a-close-btn" onClick={onClose}>
              {closeLabel}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Loading conversation history
// ---------------------------------------------------------------------------

/**
 * Animated placeholder shown while a channel's message history is being fetched.
 * Uses shimmering message-bubble skeletons paired with a hairline spinner status
 * line so opening or switching bots never flashes the empty-conversation prompt.
 */
export function ChatLoadingState({ label }: { label: string }) {
  return (
    <section
      className="bs-chat-loading"
      role="status"
      aria-live="polite"
      aria-busy="true"
      data-testid="chat-loading-state"
    >
      <div className="bs-chat-loading-bubbles" aria-hidden="true">
        <div className="bs-chat-loading-row" data-role="assistant">
          <div className="bs-chat-loading-bubble" style={{ width: "62%", height: 54 }} />
        </div>
        <div className="bs-chat-loading-row" data-role="user">
          <div className="bs-chat-loading-bubble" style={{ width: "44%", height: 38 }} />
        </div>
        <div className="bs-chat-loading-row" data-role="assistant">
          <div className="bs-chat-loading-bubble" style={{ width: "74%", height: 68 }} />
        </div>
        <div className="bs-chat-loading-row" data-role="user">
          <div className="bs-chat-loading-bubble" style={{ width: "36%", height: 36 }} />
        </div>
      </div>
      <div className="bs-chat-loading-status">
        <Spinner size={14} />
        <span>{label}</span>
      </div>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Empty conversation
// ---------------------------------------------------------------------------

/**
 * Welcome panel shown when a channel has no messages yet. Direct chats feature the bot's
 * avatar, role and quick conversation starters; group chats show a neutral group badge.
 */
export function ChatEmptyState({
  bot,
  title,
  subtitle,
  hint,
  starters = [],
  onStarter,
  variant = "default",
  badgeLabel,
}: {
  bot?: BotSummary | null;
  title: string;
  subtitle?: string | null;
  hint: string;
  starters?: string[];
  onStarter?: (text: string) => void;
  variant?: "default" | "side_chat";
  badgeLabel?: string;
}) {
  if (variant === "side_chat") {
    return (
      <section className="bs-chat-empty bs-chat-empty--side-chat" data-testid="chat-empty-state">
        <div
          className="bs-chat-empty-side-emblem"
          style={{ "--bs-empty-tone": robotPalette(bot?.color)[0] } as CSSProperties}
        >
          {bot ? (
            <ChatBotAvatar bot={bot} name={bot.name || title} size={52} />
          ) : (
            <span className="bs-chat-empty-side-fallback">
              <MessageSquare strokeWidth={1.75} />
            </span>
          )}
          <span className="bs-chat-empty-side-chip" aria-hidden="true">
            <MessageSquare size={12} strokeWidth={2} />
          </span>
        </div>
        {badgeLabel && (
          <span className="bs-chat-empty-side-tag">{badgeLabel}</span>
        )}
        <h2 className="bs-chat-empty-title bs-chat-empty-title--side">{title}</h2>
        <p className="bs-chat-empty-hint">{hint}</p>
        {starters.length > 0 && onStarter && (
          <div className="bs-chat-empty-starters">
            {starters.map((text) => (
              <button
                key={text}
                type="button"
                className="bs-chat-empty-starter"
                onClick={() => onStarter(text)}
              >
                {text}
              </button>
            ))}
          </div>
        )}
      </section>
    );
  }

  return (
    <section className="bs-chat-empty" data-testid="chat-empty-state">
      <div
        className="bs-chat-empty-avatar"
        style={{ "--bs-empty-tone": robotPalette(bot?.color)[0] } as CSSProperties}
      >
        {bot ? (
          <ChatBotAvatar bot={bot} name={bot.name || title} size={84} />
        ) : (
          <span className="bs-chat-empty-group-badge">
            <Users strokeWidth={1.6} />
          </span>
        )}
      </div>
      <h2 className="bs-chat-empty-title">{title}</h2>
      {subtitle && <p className="bs-chat-empty-subtitle">{subtitle}</p>}
      <p className="bs-chat-empty-hint">{hint}</p>
      {starters.length > 0 && onStarter && (
        <div className="bs-chat-empty-starters">
          {starters.map((text) => (
            <button
              key={text}
              type="button"
              className="bs-chat-empty-starter"
              onClick={() => onStarter(text)}
            >
              {text}
            </button>
          ))}
        </div>
      )}
    </section>
  );
}
