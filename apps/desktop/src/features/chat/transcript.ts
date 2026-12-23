// Transcript presentation rules ported from OutcomeGo's desktop chat pane:
// message grouping, idle-gap timestamps, live activity captions, group activity,
// and agent-to-agent (A2A) projection/collapsing.
import type { AppMessageKey } from "../../i18n";
import type { BotSummary, ChannelActivityRun, ChatMessage } from "../../lib/types";

export type MessageGroupPosition = "single" | "first" | "middle" | "last";

/** Transcript separators follow a fifteen-minute / calendar-day break. */
export const IDLE_GAP_MS = 15 * 60 * 1_000;

function dayOrdinal(date: Date): number {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86_400_000;
}

export function shouldShowIdleGapTimestamp(
  previousCreatedAt: string | undefined,
  createdAt: string,
): boolean {
  const current = new Date(createdAt);
  if (!Number.isFinite(current.getTime())) return false;
  if (!previousCreatedAt) return true;
  const previous = new Date(previousCreatedAt);
  if (!Number.isFinite(previous.getTime())) return false;
  return (
    Math.abs(current.getTime() - previous.getTime()) >= IDLE_GAP_MS ||
    dayOrdinal(current) !== dayOrdinal(previous)
  );
}

export function formatIdleGapTimestamp(
  createdAt: string,
  locale: string,
  labels: { today: string; yesterday: string },
  now = new Date(),
): string {
  const date = new Date(createdAt);
  if (!Number.isFinite(date.getTime())) return "";
  const daysAgo = dayOrdinal(now) - dayOrdinal(date);
  const time = new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }).format(date);
  if (daysAgo === 0) return `${labels.today} ${time}`;
  if (daysAgo === 1) return `${labels.yesterday} ${time}`;
  const calendar = new Intl.DateTimeFormat(
    locale,
    date.getFullYear() === now.getFullYear()
      ? { weekday: "short", month: "short", day: "numeric" }
      : { month: "short", day: "numeric", year: "numeric" },
  ).format(date);
  return `${calendar} ${time}`;
}

// ---------------------------------------------------------------------------
// Agent-to-agent projection
// ---------------------------------------------------------------------------

export interface A2AProjection {
  direction: "incoming" | "outgoing";
  peerId: string | null;
  peerName: string | null;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

export function a2aProjectionFor(message: ChatMessage): A2AProjection | null {
  const metadata = asRecord(message.metadata);
  if (!metadata) return null;
  const direction = metadata.fromAgent ? "incoming" : metadata.toAgent ? "outgoing" : null;
  if (!direction) return null;
  const peer = asRecord(direction === "incoming" ? metadata.fromAgent : metadata.toAgent);
  return {
    direction,
    peerId: typeof peer?.id === "string" ? peer.id : null,
    peerName: typeof peer?.name === "string" ? peer.name : null,
  };
}

export interface A2AActivityEntry {
  type: "a2a";
  id: string;
  createdAt: string;
  messages: ChatMessage[];
  peerId: string | null;
  peerName: string | null;
  direction: "incoming" | "outgoing";
}

export interface MessageEntry {
  type: "message";
  id: string;
  createdAt: string;
  message: ChatMessage;
}

export type TimelineEntry = MessageEntry | A2AActivityEntry | {
  type: "stopped";
  id: string;
  createdAt: string;
};

/** Collapse consecutive A2A messages with the same peer into one activity row. */
export function collapseA2ATimeline(
  messages: readonly ChatMessage[],
  stoppedAt: readonly string[] = [],
): TimelineEntry[] {
  const out: TimelineEntry[] = [];
  let active: (A2AActivityEntry & { key: string; lastCreatedAt: string }) | null = null;
  const stops = [...stoppedAt].sort((a, b) => Date.parse(b) - Date.parse(a));
  const insertStops = (until: number) => {
    while (stops.length && Date.parse(stops[stops.length - 1]) < until) {
      const createdAt = stops.pop()!;
      if (out.at(-1)?.type !== "stopped") {
        out.push({ type: "stopped", id: `stop:${createdAt}`, createdAt });
      }
      active = null;
    }
  };
  for (const message of messages) {
    insertStops(Date.parse(message.createdAt));
    const projection = a2aProjectionFor(message);
    if (!projection) {
      active = null;
      out.push({ type: "message", id: message.id, createdAt: message.createdAt, message });
      continue;
    }
    const peerKey = projection.peerId ?? projection.peerName;
    const key = peerKey ? `peer:${peerKey}` : `message:${message.id}`;
    if (
      active &&
      active.key === key &&
      !shouldShowIdleGapTimestamp(active.lastCreatedAt, message.createdAt)
    ) {
      active.messages.push(message);
      active.lastCreatedAt = message.createdAt;
      continue;
    }
    active = {
      type: "a2a",
      id: `a2a:${message.id}`,
      createdAt: message.createdAt,
      messages: [message],
      peerId: projection.peerId,
      peerName: projection.peerName,
      direction: projection.direction,
      key,
      lastCreatedAt: message.createdAt,
    };
    out.push(active);
  }
  insertStops(Infinity);
  return out.map((entry) => {
    if (entry.type !== "a2a") return entry;
    const { key: _key, lastCreatedAt: _last, ...rest } = entry as A2AActivityEntry & {
      key: string;
      lastCreatedAt: string;
    };
    return rest;
  });
}

export function selectA2AExchangeMessages(
  messages: readonly ChatMessage[],
  peerId: string,
): ChatMessage[] {
  return messages.filter((message) => a2aProjectionFor(message)?.peerId === peerId);
}

// ---------------------------------------------------------------------------
// Message grouping (iMessage-style bubble runs)
// ---------------------------------------------------------------------------

function sameAuthor(previous: ChatMessage | undefined, next: ChatMessage | undefined): boolean {
  if (!previous || !next) return false;
  if (a2aProjectionFor(previous) || a2aProjectionFor(next)) return false;
  if (previous.senderKind !== next.senderKind) return false;
  if (previous.senderKind === "bot" && (previous.senderBotId ?? null) !== (next.senderBotId ?? null))
    return false;
  return !shouldShowIdleGapTimestamp(previous.createdAt, next.createdAt);
}

/** Whether `next` (e.g. a live reply preview) continues `previous`'s bubble group. */
export function continuesMessageGroup(
  previous: ChatMessage | undefined,
  next: ChatMessage,
): boolean {
  return sameAuthor(previous, next);
}

export function messageGroupPosition(
  messages: readonly ChatMessage[],
  index: number,
): MessageGroupPosition {
  const withPrevious = sameAuthor(messages[index - 1], messages[index]);
  const withNext = sameAuthor(messages[index], messages[index + 1]);
  if (withPrevious && withNext) return "middle";
  if (withPrevious) return "last";
  if (withNext) return "first";
  return "single";
}

/** A bot reply immediately followed by that bot's thinking row keeps the run open. */
export function appendThinkingIndicatorToGroup(
  position: MessageGroupPosition,
  seamedToThinkingIndicator: boolean,
): MessageGroupPosition {
  if (!seamedToThinkingIndicator) return position;
  if (position === "single") return "first";
  if (position === "last") return "middle";
  return position;
}

// ---------------------------------------------------------------------------
// Live activity captions
// ---------------------------------------------------------------------------

export type ActivityKey =
  | "activityThinking"
  | "activityTyping"
  | "activityWorking"
  | "activityRunningCommands"
  | "activityDraftingFile"
  | "activityOrganizingContext"
  | "activityReadingFile"
  | "activitySearchingWeb"
  | "activityReadingWeb"
  | "activityWaitingCommand"
  | "activityOnComputer"
  | "activityMessagingAssistant"
  | "activityWaitingOtherBot"
  | "activityGeneratingPhoto";

/** Project only the active runtime item; never display tool arguments or reasoning text. */
export function thinkingActivityKey(run: ChannelActivityRun | undefined): ActivityKey {
  const item = run?.activity;
  if (!item) return "activityThinking";
  switch (item.kind) {
    case "reasoning":
      return "activityThinking";
    case "command":
      return "activityRunningCommands";
    case "file_change":
      return "activityDraftingFile";
    case "compaction":
      return "activityOrganizingContext";
    default:
      break;
  }
  switch (item.toolName ?? "") {
    case "SendToUser":
      return "activityTyping";
    case "read":
    case "Read":
    case "ReadFile":
    case "BoxRead":
      return "activityReadingFile";
    case "WebSearch":
    case "web_search":
      return "activitySearchingWeb";
    case "WebFetch":
    case "web_fetch":
      return "activityReadingWeb";
    case "write":
    case "edit":
    case "Write":
    case "Edit":
      return "activityDraftingFile";
    case "Shell":
    case "ExternalShell":
    case "bash":
    case "BoxShell":
      return "activityRunningCommands";
    case "Await":
    case "AwaitProcess":
      return "activityWaitingCommand";
    case "Computer":
    case "Screenshot":
      return "activityOnComputer";
    case "SendToAgent":
    case "UpdateAgent":
      return "activityMessagingAssistant";
    case "Task":
    case "CheckSubagent":
      return "activityWaitingOtherBot";
    case "GenerateImage":
      return "activityGeneratingPhoto";
    default:
      return item.kind === "agent_message" ? "activityThinking" : "activityWorking";
  }
}

export function activityElapsedLabel(since: number, now: number): string | null {
  const minutes = Math.floor((now - since) / 60_000);
  if (minutes < 1) return null;
  if (minutes < 60) return `${minutes}m`;
  return `${Math.floor(minutes / 60)}h${minutes % 60 ? ` ${minutes % 60}m` : ""}`;
}

export function isActiveRun(run: ChannelActivityRun): boolean {
  return run.status === "running" || run.status === "queued";
}

// ---------------------------------------------------------------------------
// Group activity (workers / readers)
// ---------------------------------------------------------------------------

export interface GroupActivity {
  workers: BotSummary[];
  readers: BotSummary[];
  typing: boolean;
  text: string;
}

type Translate = (key: AppMessageKey, vars?: Record<string, string | number>) => string;

export function groupParticipantNames(names: readonly string[], t: Translate): string {
  const displayed =
    names.length <= 3
      ? names
      : [...names.slice(0, 2), t("groupOthers", { count: names.length - 2 })];
  if (displayed.length < 2) return displayed[0] ?? t("groupBotFallback");
  return t("groupNamesAnd", {
    names: displayed.slice(0, -1).join(t("groupNamesSeparator")),
    last: displayed.at(-1) ?? "",
  });
}

/** An active group turn reads until its first tool/send; queued runs are not readers yet. */
export function groupChatActivity(
  runs: readonly ChannelActivityRun[],
  bots: ReadonlyMap<string, BotSummary>,
  t: Translate,
): GroupActivity {
  const participants = new Map<
    string,
    { bot: BotSummary; phase: "reading" | "working" | "typing"; activity: ActivityKey }
  >();
  for (const run of runs) {
    if (!isActiveRun(run)) continue;
    const bot = bots.get(run.botId);
    if (!bot) continue;
    const activity = thinkingActivityKey(run);
    const phase =
      activity === "activityTyping"
        ? "typing"
        : run.status === "running" && !run.committed && activity === "activityThinking"
          ? "reading"
          : "working";
    const previous = participants.get(bot.id);
    if (!previous || previous.phase === "reading" || phase === "typing")
      participants.set(bot.id, { bot, phase, activity });
  }
  const values = [...participants.values()];
  const workers = values.filter(({ phase }) => phase !== "reading").map(({ bot }) => bot);
  const readers = values.filter(({ phase }) => phase === "reading").map(({ bot }) => bot);
  const typing =
    workers.length > 0 &&
    values.filter(({ phase }) => phase !== "reading").every(({ phase }) => phase === "typing");
  const singleWorkerActivity =
    workers.length === 1 ? values.find(({ phase }) => phase !== "reading")?.activity : undefined;
  const toolCaption =
    singleWorkerActivity &&
    !["activityThinking", "activityWorking", "activityTyping"].includes(singleWorkerActivity)
      ? t(singleWorkerActivity)
      : undefined;
  const workerNames = groupParticipantNames(
    workers.map((bot) => bot.name),
    t,
  );
  const readerNames = groupParticipantNames(
    readers.map((bot) => bot.name),
    t,
  );
  const working =
    toolCaption ??
    (workers.length
      ? t(typing ? "groupIsTyping" : "groupIsWorking", { names: workerNames })
      : "");
  const reading = readers.length ? t("groupIsReading", { names: readerNames }) : "";
  const caption = [working, reading].filter(Boolean).join(" · ");
  return { workers, readers, typing, text: caption ? `${caption}…` : "" };
}

// ---------------------------------------------------------------------------
// Sender name colours (theme-aware text palette keyed by avatar tone)
// ---------------------------------------------------------------------------

const SENDER_COLORS: Record<string, readonly [string, string]> = {
  indigo: ["#0c64c1", "#459ffe"],
  amber: ["#c24e00", "#ff8838"],
  orchid: ["#c22476", "#ff5eb1"],
  teal: ["#008f7e", "#38cbba"],
  slate: ["#3d3d3d", "#b7b7b7"],
  graphite: ["#3d3d3d", "#b7b7b7"],
};

export function groupSenderColors(tone?: string | null): readonly [string, string] {
  return SENDER_COLORS[tone ?? ""] ?? SENDER_COLORS.slate;
}
