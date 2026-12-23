// Transcript building blocks replicating OutcomeGo's chat pane: bubble rows with
// group positions, the bot thinking slot with a rolling shimmer caption, group
// activity (workers + readers), agent-to-agent rows and the A2A exchange sheet.
import {
  useEffect,
  useLayoutEffect,
  useState,
  type AnimationEvent,
  type CSSProperties,
  type HTMLAttributes,
  type ReactNode,
} from "react";
import { ArrowLeftRight, ChevronRight, LockKeyhole, Users } from "lucide-react";
import { BotAvatar, botToneVar, PrimaryBotCrownBadge } from "../../components/brand/BotAvatar";
import { robotPalette } from "../../components/brand/robotLooks";
import { Spinner } from "../../components/ui";
import { cn } from "../../lib/cn";
import type { BotSummary } from "../../lib/types";
import {
  activityElapsedLabel,
  groupSenderColors,
  type GroupActivity,
  type MessageGroupPosition,
} from "./transcript";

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
// Thinking presence + caption
// ---------------------------------------------------------------------------

export type ThinkingPhase = "hidden" | "visible" | "exiting";

export function useThinkingPresence(active: boolean, exitMs: number): ThinkingPhase {
  const [phase, setPhase] = useState<ThinkingPhase>(active ? "visible" : "hidden");
  useEffect(() => {
    if (active) {
      setPhase("visible");
      return;
    }
    setPhase((current) => (current === "visible" ? "exiting" : current));
  }, [active]);
  useEffect(() => {
    if (phase !== "exiting") return;
    const timer = window.setTimeout(() => {
      setPhase((current) => (current === "exiting" ? "hidden" : current));
    }, exitMs);
    return () => window.clearTimeout(timer);
  }, [exitMs, phase]);
  return active ? "visible" : phase;
}

type HeldActivity = { text: string; since: number; previous: string | null };

function useNow(intervalMs: number, enabled: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!enabled) return;
    const timer = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(timer);
  }, [enabled, intervalMs]);
  return now;
}

/** Coalesces rapid updates to the newest caption and rolls between captions in groups. */
export function ThinkingCaption({ text, group = false }: { text: string; group?: boolean }) {
  const [held, setHeld] = useState<HeldActivity>(() => ({
    text,
    since: Date.now(),
    previous: null,
  }));
  const now = useNow(60_000, !group);
  const hold = group ? 1_200 : 800;
  useEffect(() => {
    if (held.text === text) return;
    const update = () =>
      setHeld((value) =>
        text === value.text || Date.now() - value.since < hold
          ? value
          : { text, since: Date.now(), previous: value.text },
      );
    const remaining = held.since + hold - Date.now();
    if (remaining <= 0) {
      update();
      return;
    }
    const timer = window.setTimeout(update, remaining);
    return () => window.clearTimeout(timer);
  }, [held, hold, text]);
  const elapsed = group ? null : activityElapsedLabel(held.since, now);
  return (
    <span className="bs-thinking-label" data-group={group || undefined}>
      <span
        className="bs-activity-caption"
        key={held.since}
        data-changed={held.previous !== null || undefined}
      >
        {group && held.previous && (
          <span aria-hidden="true" className="bs-activity-previous">
            {held.previous}
          </span>
        )}
        <span className="bs-activity-current">
          <span className="bs-activity-shimmer">{held.text}</span>
        </span>
      </span>
      {elapsed && <span className="bs-activity-elapsed">{elapsed}</span>}
    </span>
  );
}

// ---------------------------------------------------------------------------
// Group activity (one worker mark cycling + reader cluster)
// ---------------------------------------------------------------------------

type ReaderSeat = { bot: BotSummary; departing: boolean; rank: number };

function GroupReaders({ readers }: { readers: BotSummary[] }) {
  const [seats, setSeats] = useState<ReaderSeat[]>(() =>
    readers.map((bot, rank) => ({ bot, rank, departing: false })),
  );
  const currentIds = new Set(readers.map((bot) => bot.id));
  if (
    readers.some((bot) => !seats.some((seat) => seat.bot.id === bot.id && !seat.departing)) ||
    seats.some((seat) => seat.departing === currentIds.has(seat.bot.id))
  ) {
    const retained = seats.map((seat) => ({
      ...seat,
      bot: readers.find((bot) => bot.id === seat.bot.id) ?? seat.bot,
      departing: !currentIds.has(seat.bot.id),
    }));
    const added = readers.filter((bot) => !seats.some((seat) => seat.bot.id === bot.id));
    setSeats([...retained, ...added.map((bot, rank) => ({ bot, rank, departing: false }))]);
  }
  useEffect(() => {
    if (!seats.some((seat) => seat.departing)) return;
    const timer = window.setTimeout(
      () => setSeats((value) => value.filter((seat) => !seat.departing)),
      160,
    );
    return () => window.clearTimeout(timer);
  }, [seats]);
  if (seats.length === 0) return null;
  let position = 0;
  return (
    <span
      className="bs-group-reader-cluster"
      data-reading-count={readers.length}
      style={{ width: readers.length ? 18 + (readers.length - 1) * 22 : 0 }}
    >
      {seats.map((seat, index) => {
        const offset = position * 22;
        if (!seat.departing) position++;
        return (
          <span
            className="bs-group-reader-seat"
            data-reader-id={seat.bot.id}
            data-departing={seat.departing || undefined}
            key={seat.bot.id}
            style={{ transform: `translateX(${offset}px)`, zIndex: seats.length - index }}
          >
            <span
              className="bs-group-reader-disc"
              style={{ animationDelay: seat.departing ? "0ms" : `${seat.rank * 45}ms` }}
            >
              <span className="bs-group-reader-breathe" style={{ animationDelay: `${index * -400}ms` }}>
                <ChatBotAvatar bot={seat.bot} name={seat.bot.name} size={18} />
              </span>
            </span>
          </span>
        );
      })}
    </span>
  );
}

export function GroupActivityContent({ activity }: { activity: GroupActivity }) {
  const { workers, readers, typing, text } = activity;
  const [cycle, setCycle] = useState(0);
  const [presence, setPresence] = useState({ workers, arriving: false, departing: false });
  const workersPresent = workers.length > 0;
  if (workersPresent && (workers !== presence.workers || presence.departing)) {
    setPresence({
      workers,
      departing: false,
      arriving: presence.arriving || presence.workers.length === 0 || presence.departing,
    });
  } else if (!workersPresent && presence.workers.length > 0 && !presence.departing) {
    setPresence({ ...presence, departing: true });
  }
  useEffect(() => {
    if (workers.length < 2) return;
    const timer = window.setInterval(() => setCycle((value) => value + 1), 2_000);
    return () => window.clearInterval(timer);
  }, [workers.length]);
  useEffect(() => {
    if (!presence.departing) return;
    const timer = window.setTimeout(
      () => setPresence({ workers: [], arriving: false, departing: false }),
      140,
    );
    return () => window.clearTimeout(timer);
  }, [presence.departing]);
  const visible = workersPresent ? workers : presence.workers;
  const bot = visible.length > 0 ? visible[cycle % visible.length] : undefined;
  return (
    <>
      <span className="bs-group-activity-mark-seat" data-present={workersPresent || undefined}>
        {bot && (
          <span
            className="bs-group-activity-mark"
            data-departing={!workersPresent || undefined}
            data-arriving={presence.arriving || undefined}
            data-composing={typing || undefined}
            data-activity-bot-id={bot.id}
            onAnimationEnd={(event) => {
              if (
                event.target === event.currentTarget &&
                event.animationName === "bs-group-participant-enter"
              ) {
                setPresence((value) => ({ ...value, arriving: false }));
              }
            }}
          >
            <ChatBotAvatar bot={bot} name={bot.name} size={22} thinking />
          </span>
        )}
      </span>
      <span className="bs-group-activity-tail" data-has-mark={visible.length > 0 || undefined}>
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
  /** When set, the status row is a button that opens the bot's tool-call log. */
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
              aria-label={openLabel ? `${group ? text : `${bot?.name ?? ""}: ${text}`} · ${openLabel}` : undefined}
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
// Idle-gap timestamp + sender name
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
  const [light, dark] = groupSenderColors(bot?.color);
  const style = { "--sender-light": light, "--sender-dark": dark } as CSSProperties;
  const label = (
    <span className="bs-group-sender-name" data-message-agent-name="" style={style}>
      {name}
    </span>
  );
  if (kind === "exchange") return label;
  return (
    <div className="bs-group-sender">
      <ChatBotAvatar bot={bot} name={name} size={22} />
      {label}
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
  /** Hover actions placed beside the bubble. */
  actions?: ReactNode;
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
  const statusEl = status ? (
    <div className="bs-message-status" data-role={from}>
      {status}
    </div>
  ) : null;
  const actionsEl = actions ? (
    <div className="bs-message-actions" data-role={from}>
      {actions}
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
        {actionsEl}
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
            <div className={cn("flex min-w-0 flex-1", from === "user" ? "justify-end" : "justify-start")}>
              <div className="bs-message-with-actions" data-role={from} data-group-position={groupPosition}>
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
                    {actionsEl}
                  </>
                )}
              </div>
            </div>
          </div>
        )}
        {footer && <div className="bs-message-footer">{footer}</div>}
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
  children: ReactNode;
}) {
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
          <div className="inline-flex min-w-max items-center gap-1.5 whitespace-nowrap" data-a2a-header-pair="">
            <ChatBotAvatar bot={self.bot} name={self.name} size={16} />
            <span className="ml-0.5 text-[13px] font-medium text-[var(--text-primary)]">{self.name}</span>
            <span className="bs-a2a-exchange-header-tail" data-state={phase}>
              <ArrowLeftRight className="size-3.5 shrink-0 text-[var(--text-tertiary)]" />
              <ChatBotAvatar bot={peer.bot} name={peer.name} size={16} />
              <span className="ml-0.5 text-[13px] font-medium text-[var(--text-primary)]">{peer.name}</span>
            </span>
          </div>
        </header>
        <div className="bs-a2a-exchange-scroll">{children}</div>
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
}: {
  bot?: BotSummary | null;
  title: string;
  subtitle?: string | null;
  hint: string;
  starters?: string[];
  onStarter?: (text: string) => void;
}) {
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
