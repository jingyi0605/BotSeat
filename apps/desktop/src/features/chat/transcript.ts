// Transcript presentation helpers for BotSeat desktop chat:
// bubble run grouping, idle-gap dividers, live status labels, group presence,
// and agent-to-agent (A2A) exchange folding.
import type { AppMessageKey } from "../../i18n";
import type { BotSummary, ChannelActivityRun, ChatMessage } from "../../lib/types";

export type MessageGroupPosition = "single" | "first" | "middle" | "last";

/** Threshold (15 minutes) for inserting a new timestamp separator in the transcript. */
export const IDLE_GAP_MS = 15 * 60 * 1_000;

const MS_PER_DAY = 86_400_000;

function calendarDayIndex(date: Date): number {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / MS_PER_DAY;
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
    calendarDayIndex(current) !== calendarDayIndex(previous)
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
  const dayDelta = calendarDayIndex(now) - calendarDayIndex(date);
  const timePart = new Intl.DateTimeFormat(locale, {
    hour: "numeric",
    minute: "2-digit",
  }).format(date);
  if (dayDelta === 0) return `${labels.today} ${timePart}`;
  if (dayDelta === 1) return `${labels.yesterday} ${timePart}`;
  const datePart = new Intl.DateTimeFormat(
    locale,
    date.getFullYear() === now.getFullYear()
      ? { weekday: "short", month: "short", day: "numeric" }
      : { month: "short", day: "numeric", year: "numeric" },
  ).format(date);
  return `${datePart} ${timePart}`;
}

export function formatMessageTime(createdAt: string, locale: string): string {
  const date = new Date(createdAt);
  if (!Number.isFinite(date.getTime())) return "";
  return new Intl.DateTimeFormat(locale, {
    hour: "2-digit",
    minute: "2-digit",
  }).format(date);
}

export function formatMessageFullDateTime(createdAt: string, locale: string): string {
  const date = new Date(createdAt);
  if (!Number.isFinite(date.getTime())) return "";
  return new Intl.DateTimeFormat(locale, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  }).format(date);
}

// ---------------------------------------------------------------------------
// Agent-to-agent projection
// ---------------------------------------------------------------------------

export interface A2AProjection {
  direction: "incoming" | "outgoing";
  peerId: string | null;
  peerName: string | null;
}

function toRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

export function a2aProjectionFor(message: ChatMessage): A2AProjection | null {
  const meta = toRecord(message.metadata);
  if (!meta) return null;

  let direction: "incoming" | "outgoing";
  let rawPeer: unknown;
  if (meta.fromAgent) {
    direction = "incoming";
    rawPeer = meta.fromAgent;
  } else if (meta.toAgent) {
    direction = "outgoing";
    rawPeer = meta.toAgent;
  } else {
    return null;
  }

  const peerObj = toRecord(rawPeer);
  return {
    direction,
    peerId: typeof peerObj?.id === "string" ? peerObj.id : null,
    peerName: typeof peerObj?.name === "string" ? peerObj.name : null,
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

export interface VoiceConversationEntry {
  type: "voice";
  id: string;
  createdAt: string;
  messages: ChatMessage[];
  sessionId: string;
}

export interface MessageEntry {
  type: "message";
  id: string;
  createdAt: string;
  message: ChatMessage;
}

export type TimelineEntry =
  | MessageEntry
  | A2AActivityEntry
  | VoiceConversationEntry
  | {
      type: "stopped";
      id: string;
      createdAt: string;
    };

/** Spoken turns carry `metadata.voice`; returns the sessionId (or `""` if omitted) or `null` for non-voice messages. */
export function voiceSessionIdFor(message: ChatMessage): string | null {
  const voice = toRecord(toRecord(message.metadata)?.voice);
  if (!voice) return null;
  return typeof voice.sessionId === "string" ? voice.sessionId : "";
}

/** Folds each consecutive run of voice messages from one session into a single collapsed entry. */
export function collapseVoiceTimeline(entries: readonly TimelineEntry[]): TimelineEntry[] {
  const collapsed: TimelineEntry[] = [];
  let active: VoiceConversationEntry | null = null;
  for (const entry of entries) {
    if (entry.type !== "message") {
      active = null;
      collapsed.push(entry);
      continue;
    }
    const sessionId = voiceSessionIdFor(entry.message);
    if (sessionId === null) {
      active = null;
      collapsed.push(entry);
      continue;
    }
    if (active && active.sessionId === sessionId) {
      active.messages.push(entry.message);
      continue;
    }
    active = {
      type: "voice",
      id: `voice:${entry.message.id}`,
      createdAt: entry.createdAt,
      messages: [entry.message],
      sessionId,
    };
    collapsed.push(active);
  }
  return collapsed;
}

/** Groups adjacent A2A messages with the same peer into a single summary entry. */
export function collapseA2ATimeline(
  messages: readonly ChatMessage[],
  stoppedAt: readonly string[] = [],
): TimelineEntry[] {
  const timeline: TimelineEntry[] = [];
  let openBucket: {
    entry: A2AActivityEntry;
    peerKey: string;
    latestAt: string;
  } | null = null;

  const stopStack = [...stoppedAt].sort((a, b) => Date.parse(b) - Date.parse(a));
  const flushStopsBefore = (cutoffMs: number) => {
    while (stopStack.length > 0 && Date.parse(stopStack[stopStack.length - 1]!) < cutoffMs) {
      const ts = stopStack.pop()!;
      if (timeline.at(-1)?.type !== "stopped") {
        timeline.push({ type: "stopped", id: `stop:${ts}`, createdAt: ts });
      }
      openBucket = null;
    }
  };

  for (const msg of messages) {
    flushStopsBefore(Date.parse(msg.createdAt));
    const proj = a2aProjectionFor(msg);
    if (!proj) {
      openBucket = null;
      timeline.push({ type: "message", id: msg.id, createdAt: msg.createdAt, message: msg });
      continue;
    }

    const identity = proj.peerId ?? proj.peerName;
    const peerKey = identity ? `peer:${identity}` : `message:${msg.id}`;
    if (
      openBucket &&
      openBucket.peerKey === peerKey &&
      !shouldShowIdleGapTimestamp(openBucket.latestAt, msg.createdAt)
    ) {
      openBucket.entry.messages.push(msg);
      openBucket.latestAt = msg.createdAt;
      continue;
    }

    const entry: A2AActivityEntry = {
      type: "a2a",
      id: `a2a:${msg.id}`,
      createdAt: msg.createdAt,
      messages: [msg],
      peerId: proj.peerId,
      peerName: proj.peerName,
      direction: proj.direction,
    };
    openBucket = { entry, peerKey, latestAt: msg.createdAt };
    timeline.push(entry);
  }

  flushStopsBefore(Infinity);
  return timeline;
}

export function selectA2AExchangeMessages(
  messages: readonly ChatMessage[],
  peerId: string,
): ChatMessage[] {
  return messages.filter((msg) => a2aProjectionFor(msg)?.peerId === peerId);
}

// ---------------------------------------------------------------------------
// System timeline events
// ---------------------------------------------------------------------------

export type AutomationChangeAction =
  | "created"
  | "updated"
  | "deleted"
  | "enabled"
  | "disabled"
  | "unknown";

export type SystemTimelineEvent =
  | {
      kind: "identity_changed";
      revisionId: string;
      previousRevisionId: string | null;
      source: string;
      charCount: number;
      restoredFromId: string | null;
    }
  | {
      kind: "automation_changed";
      action: AutomationChangeAction;
      automationId: string | null;
      automationName: string;
    }
  | {
      kind: "name_changed";
      from: string;
      to: string;
    }
  | {
      kind: "routine_triggered";
      routineId: string | null;
      routineName: string;
      routineExecutionId: string | null;
      prompt: string;
    }
  | {
      kind: "generic_event";
      eventType: string;
      fallbackText: string;
    };

/**
 * Parses system timeline events from `channel_messages.metadata`.
 * Supports both flat BotSeat shapes (`metadata.event = "identity-changed"`) and
 * nested event envelopes (`metadata = { type: "event", event: { type: "...", ... } }`),
 * as well as routine-triggered system messages (`metadata.routineId` / `metadata.routineName`).
 */
export function parseSystemTimelineEvent(message: ChatMessage): SystemTimelineEvent | null {
  if (message.senderKind !== "system") return null;
  const meta = toRecord(message.metadata);
  if (!meta) return null;

  const nestedEvent = toRecord(meta.event);
  const eventType =
    typeof nestedEvent?.type === "string"
      ? nestedEvent.type
      : typeof meta.event === "string"
        ? meta.event
        : null;
  const payload = nestedEvent ?? meta;

  if (eventType === "identity-changed" && typeof payload.revisionId === "string" && payload.revisionId.trim().length > 0) {
    const rawCount =
      typeof payload.charCount === "number"
        ? payload.charCount
        : typeof payload.length === "number"
          ? payload.length
          : 0;
    return {
      kind: "identity_changed",
      revisionId: payload.revisionId.trim(),
      previousRevisionId:
        typeof payload.previousRevisionId === "string" && payload.previousRevisionId.trim().length > 0
          ? payload.previousRevisionId.trim()
          : null,
      source: typeof payload.source === "string" && payload.source ? payload.source : "bot",
      charCount: Number.isFinite(rawCount) ? rawCount : 0,
      restoredFromId:
        typeof payload.restoredFromId === "string" && payload.restoredFromId.trim().length > 0
          ? payload.restoredFromId.trim()
          : null,
    };
  }

  if (eventType === "automation-changed") {
    const rawAction = typeof payload.action === "string" ? payload.action : "";
    const action: AutomationChangeAction =
      rawAction === "created" ||
      rawAction === "updated" ||
      rawAction === "deleted" ||
      rawAction === "enabled" ||
      rawAction === "disabled"
        ? rawAction
        : "unknown";
    const automationId =
      typeof payload.automationId === "string" && payload.automationId.trim()
        ? payload.automationId
        : null;
    const automationName =
      typeof payload.automationName === "string" ? payload.automationName.trim() : "";
    return {
      kind: "automation_changed",
      action,
      automationId,
      automationName,
    };
  }

  if (eventType === "name-changed") {
    const from = typeof payload.from === "string" ? payload.from.trim() : "";
    const to = typeof payload.to === "string" ? payload.to.trim() : "";
    return {
      kind: "name_changed",
      from,
      to,
    };
  }

  const routineName = typeof meta.routineName === "string" ? meta.routineName.trim() : "";
  const routineId =
    typeof meta.routineId === "string" && meta.routineId.trim() ? meta.routineId : null;
  if (routineId || routineName) {
    const routineExecutionId =
      typeof meta.routineExecutionId === "string" && meta.routineExecutionId.trim()
        ? meta.routineExecutionId
        : null;
    const prompt =
      message.content.trim() || (typeof meta.content === "string" ? meta.content.trim() : "");
    return {
      kind: "routine_triggered",
      routineId,
      routineName,
      routineExecutionId,
      prompt,
    };
  }

  if (meta.type === "event" || eventType) {
    return {
      kind: "generic_event",
      eventType: eventType ?? "event",
      fallbackText: message.content.trim(),
    };
  }

  return null;
}

/** Returns false for parsed system events that have no visible content to display. */
export function isVisibleSystemTimelineEvent(event: SystemTimelineEvent): boolean {
  if (event.kind === "name_changed") return Boolean(event.to);
  if (event.kind === "generic_event") return Boolean(event.fallbackText);
  return true;
}

// ---------------------------------------------------------------------------
// Bubble run grouping
// ---------------------------------------------------------------------------

function sharesBubbleRun(previous: ChatMessage | undefined, next: ChatMessage | undefined): boolean {
  if (!previous || !next) return false;
  if (a2aProjectionFor(previous) || a2aProjectionFor(next)) return false;
  if (parseSystemTimelineEvent(previous) || parseSystemTimelineEvent(next)) return false;
  if (previous.senderKind !== next.senderKind) return false;
  if (
    previous.senderKind === "bot" &&
    (previous.senderBotId ?? null) !== (next.senderBotId ?? null)
  ) {
    return false;
  }
  return !shouldShowIdleGapTimestamp(previous.createdAt, next.createdAt);
}

/** True when `next` belongs to the same uninterrupted bubble cluster as `previous`. */
export function continuesMessageGroup(
  previous: ChatMessage | undefined,
  next: ChatMessage,
): boolean {
  return sharesBubbleRun(previous, next);
}

export function messageGroupPosition(
  messages: readonly ChatMessage[],
  index: number,
): MessageGroupPosition {
  const linksBefore = sharesBubbleRun(messages[index - 1], messages[index]);
  const linksAfter = sharesBubbleRun(messages[index], messages[index + 1]);
  if (linksBefore && linksAfter) return "middle";
  if (linksBefore) return "last";
  if (linksAfter) return "first";
  return "single";
}

/** Extends the last bubble's group position when a thinking indicator is attached right beneath it. */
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
// Live activity status mapping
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

const GENERIC_ACTIVITY_KEYS: ReadonlySet<ActivityKey> = new Set([
  "activityThinking",
  "activityWorking",
  "activityTyping",
]);

/** Maps the current runtime item to a safe status key without leaking arguments or reasoning. */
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

export function activityElapsedLabel(startedAtMs: number, currentMs: number): string | null {
  const totalMinutes = Math.floor((currentMs - startedAtMs) / 60_000);
  if (totalMinutes < 1) return null;
  if (totalMinutes < 60) return `${totalMinutes}m`;
  const hours = Math.floor(totalMinutes / 60);
  const rem = totalMinutes % 60;
  return rem > 0 ? `${hours}h ${rem}m` : `${hours}h`;
}

export function isActiveRun(run: ChannelActivityRun): boolean {
  return run.status === "running" || run.status === "queued";
}

// ---------------------------------------------------------------------------
// Group activity summary
// ---------------------------------------------------------------------------

export interface GroupActivity {
  workers: BotSummary[];
  readers: BotSummary[];
  typing: boolean;
  text: string;
}

type Translate = (key: AppMessageKey, vars?: Record<string, string | number>) => string;

export function groupParticipantNames(names: readonly string[], t: Translate): string {
  const visible =
    names.length > 3
      ? [names[0]!, names[1]!, t("groupOthers", { count: names.length - 2 })]
      : names;

  if (visible.length === 0) return t("groupBotFallback");
  if (visible.length === 1) return visible[0]!;

  const head = visible.slice(0, -1).join(t("groupNamesSeparator"));
  const tail = visible[visible.length - 1] ?? "";
  return t("groupNamesAnd", { names: head, last: tail });
}

type ParticipantPhase = "reading" | "working" | "typing";

interface ParticipantState {
  bot: BotSummary;
  phase: ParticipantPhase;
  activity: ActivityKey;
}

/** Summarizes active group turns into working vs. reading bots and a composite status caption. */
export function groupChatActivity(
  runs: readonly ChannelActivityRun[],
  bots: ReadonlyMap<string, BotSummary>,
  t: Translate,
): GroupActivity {
  const byBotId = new Map<string, ParticipantState>();

  for (const run of runs) {
    if (!isActiveRun(run)) continue;
    const bot = bots.get(run.botId);
    if (!bot) continue;

    const activity = thinkingActivityKey(run);
    let phase: ParticipantPhase = "working";
    if (activity === "activityTyping") {
      phase = "typing";
    } else if (run.status === "running" && !run.committed && activity === "activityThinking") {
      phase = "reading";
    }

    const existing = byBotId.get(bot.id);
    if (!existing || existing.phase === "reading" || phase === "typing") {
      byBotId.set(bot.id, { bot, phase, activity });
    }
  }

  const workers: BotSummary[] = [];
  const readers: BotSummary[] = [];
  let everyWorkerTyping = true;
  let soleWorkerActivity: ActivityKey | undefined;

  for (const entry of byBotId.values()) {
    if (entry.phase === "reading") {
      readers.push(entry.bot);
      continue;
    }
    workers.push(entry.bot);
    if (entry.phase !== "typing") {
      everyWorkerTyping = false;
    }
    soleWorkerActivity = workers.length === 1 ? entry.activity : undefined;
  }

  const typing = workers.length > 0 && everyWorkerTyping;
  const specificToolCaption =
    soleWorkerActivity && !GENERIC_ACTIVITY_KEYS.has(soleWorkerActivity)
      ? t(soleWorkerActivity)
      : null;

  const segments: string[] = [];
  if (specificToolCaption) {
    segments.push(specificToolCaption);
  } else if (workers.length > 0) {
    const names = groupParticipantNames(
      workers.map((b) => b.name),
      t,
    );
    segments.push(t(typing ? "groupIsTyping" : "groupIsWorking", { names }));
  }

  if (readers.length > 0) {
    const names = groupParticipantNames(
      readers.map((b) => b.name),
      t,
    );
    segments.push(t("groupIsReading", { names }));
  }

  const joined = segments.join(" · ");
  return {
    workers,
    readers,
    typing,
    text: joined.length > 0 ? `${joined}…` : "",
  };
}

// ---------------------------------------------------------------------------
// Theme-aware sender label palette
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
