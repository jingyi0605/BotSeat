import {
  createContext,
  createElement,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { BotSeatApiError } from "../lib/api-client";
import { clearChatDraft, writeChatDraft, type ChatDraftReply } from "../lib/chat-drafts";
import { EventStreamClient, type StreamTransport } from "../lib/event-stream";
import { dispatchMemoryEvent, resetMemoryEventState } from "../lib/memory-events";
import type {
  ActiveRunSummary,
  ActivityPanelOverview,
  BotSummary,
  BotTaskView,
  ChannelActivityRun,
  ChannelSummary,
  ChannelUnread,
  ClientBootstrapSnapshot,
  CreateQuickTaskInput,
  CreateSideChatInput,
  SearchHit,
  SideChatView,
  UserTimeZoneView,
  WireProductEvent,
} from "../lib/types";
import {
  readCachedWorkspaceSnapshot,
  writeCachedChannelDetail,
  writeCachedWorkspaceSnapshot,
} from "../lib/workspace-cache";
import { useChannelUnread } from "./channel-unread";
import { isEmployeeInstanceUnassignedError, useAuth } from "./auth";

const BOOTSTRAP_RETRY_INTERVAL_MS = 1_500;

export type WorkspaceNavSection =
  | "chat"
  | "outcomes"
  | "routines"
  | "plugins"
  | "settings";

export interface WorkspaceContextValue {
  snapshot: ClientBootstrapSnapshot | null;
  activity: ActivityPanelOverview | null;
  loading: boolean;
  loadError: string | null;
  cursor: string;
  transport: StreamTransport;
  reconnectSeq: number;
  recentEvents: WireProductEvent[];
  activeSection: WorkspaceNavSection;
  selectedBotId: string | null;
  selectedChannelId: string | null;
  inspectorOpen: boolean;
  searchOpen: boolean;
  searchHits: SearchHit[];
  searching: boolean;
  unreadByChannel: Record<string, number>;
  serverUnread?: Record<string, ChannelUnread>;
  refreshUnread: () => void;
  channelEventSeq: Record<string, number>;
  clearedChannelSeq: Record<string, number>;
  routineEventSeq: number;
  goalEventSeq: number;
  pluginEventSeq: number;
  enterpriseEventSeq: number;
  projectKnowledgeEventSeq: number;
  projectKnowledgeEventSeqByProject: Record<string, number>;
  projectScheduleEventSeq: number;
  preferencesEventSeq: number;
  timeZoneEventSeq: number;
  latestTimeZone: UserTimeZoneView | null;
  // Spec 023 — Parallel tasks & temporary sessions (`bot_tasks`, `bot_side_chat`)
  botTasksByBot: Record<string, BotTaskView[]>;
  sideChatsByBot: Record<string, SideChatView[]>;
  activeSideChatByBot: Record<string, string | null>;
  parallelTasksUnsupported: boolean;
  sideChatsUnsupported: boolean;
  taskEventSeq: number;
  sideChatEventSeq: number;
  refreshBotTasks: (botId: string) => Promise<void>;
  refreshSideChats: (botId: string) => Promise<void>;
  openSideChat: (botId: string, channelId: string) => void;
  returnToPrimaryDm: (botId: string) => void;
  createSideChat: (
    botId: string,
    input?: Partial<CreateSideChatInput> & { quotedReply?: ChatDraftReply | null },
  ) => Promise<SideChatView | null>;
  renameSideChat: (botId: string, channelId: string, name: string) => Promise<SideChatView | null>;
  closeSideChat: (botId: string, channelId: string) => Promise<void>;
  deleteSideChat: (botId: string, channelId: string) => Promise<void>;
  createQuickTask: (botId: string, input: CreateQuickTaskInput) => Promise<BotTaskView | null>;
  deleteBotTask: (botId: string, taskId: string) => Promise<void>;
  clearFinishedBotTasks: (botId: string) => Promise<void>;
  setActiveSection: (section: WorkspaceNavSection) => void;
  selectBot: (botId: string) => void;
  selectChannel: (channelId: string) => void;
  setInspectorOpen: (open: boolean) => void;
  setSearchOpen: (open: boolean) => void;
  runSearch: (query: string) => Promise<void>;
  refreshSnapshot: () => Promise<string>;
  reconcileChannelActiveRuns: (channelId: string, runs: ChannelActivityRun[]) => void;
  markChannelCleared: (channelId: string) => void;
  nudgeReconnect: () => void;
}

const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

/**
 * Resolves the single direct conversation (`channelId`) bound 1:1 to a Bot.
 * Prefers the server-authoritative `bot.dmChannelId`, then falls back to matching
 * explicit user-bot DM channels (`bot_dm` / `direct`, never internal `agent_dm`)
 * by id, active run, latest message sender, or bot name, and finally `bot.id`.
 */
export function resolveBotDirectChannelId(
  bot: BotSummary,
  snapshot: ClientBootstrapSnapshot | null,
): string {
  if (bot.dmChannelId) return bot.dmChannelId;
  if (!snapshot) return bot.id;
  const directChannels = snapshot.channels.filter(
    (c) => c.kind === "bot_dm" || c.kind === "direct",
  );
  const stripped = bot.id.replace(/^bot-/, "");

  const byId = directChannels.find(
    (c) => c.id === `chan-${bot.id}` || c.id === `chan-${stripped}` || c.id.includes(bot.id),
  );
  if (byId) return byId.id;

  const byRun = snapshot.activeRuns.find(
    (r) => r.botId === bot.id && r.channelId && directChannels.some((c) => c.id === r.channelId),
  );
  if (byRun?.channelId) return byRun.channelId;

  const byMsg = snapshot.latestMessages.find(
    (m) => m.senderBotId === bot.id && directChannels.some((c) => c.id === m.channelId),
  );
  if (byMsg) return byMsg.channelId;

  const normalizedName = bot.name.trim();
  const byName = directChannels.find((c) => (c.name ?? "").trim() === normalizedName);
  if (byName) return byName.id;

  if (snapshot.bots.length === 1 && directChannels.length === 1) {
    return directChannels[0].id;
  }

  return bot.id;
}

/**
 * Event topics that mutate workspace roster, channel metadata, or live run state and should
 * trigger a coalesced background bootstrap refresh for authoritative synchronization.
 */
const ROSTER_REFRESH_TOPICS = new Set<string>([
  "bot.created",
  "bot.updated",
  "bot.archived",
  "bot.ready",
  "bot.state.updated",
  "bot.provisioning_retried",
  "bot.provisioning_failed",
  "agent.profile_updated_by_agent",
  "enterprise.template.bot_imported",
  "enterprise.template.applied_to_bot",
  "channel.created",
  "channel.created_by_agent",
  "channel.deleted",
  "channel.cleared",
  "channel.renamed",
  "channel.profile.updated",
  "channel.avatar.updated",
  "channel.members.updated",
  "channel.members_updated_by_agent",
  "channel.coordination.updated",
  "channel.notification_mute.updated",
  "channel.sidebar_visibility.updated",
  "channel.round.created",
  "channel.round.completed",
  "channel.round.stopped",
  "run.cancelled",
  "run.interrupted",
  "run.priority_interrupted",
  "request.stopped",
  "runtime.recovered",
]);

/** Silent background maintenance runs that should not light up the user-facing bot working badge. */
const SILENT_BACKGROUND_RUN_ORIGINS = new Set<string>(["curation", "voice_digest_silent"]);

export function isActiveRunStatus(status: string): boolean {
  return status === "running" || status === "queued";
}

export function isVisibleActiveRun(run: Pick<ActiveRunSummary, "status" | "origin">): boolean {
  return isActiveRunStatus(run.status) && !SILENT_BACKGROUND_RUN_ORIGINS.has(run.origin);
}

function isPureRunStateEvent(ev: WireProductEvent): boolean {
  if (ev.topic !== "bot.state.updated") return false;
  const rawRun = ev.payload.run;
  if (!rawRun || typeof rawRun !== "object" || Array.isArray(rawRun)) return false;
  return Object.keys(ev.payload).every((k) => k === "botId" || k === "run");
}

function parseRunSummaryPayload(
  raw: unknown,
  fallbackCreatedAt: string,
): ActiveRunSummary | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  const id = typeof obj.id === "string" ? obj.id : "";
  const botId = typeof obj.botId === "string" ? obj.botId : "";
  const status = typeof obj.status === "string" ? obj.status : "";
  if (!id || !botId || !status) return null;
  return {
    id,
    botId,
    channelId: typeof obj.channelId === "string" ? obj.channelId : null,
    origin: typeof obj.origin === "string" && obj.origin ? obj.origin : "user",
    status,
    backgroundWorkPending: obj.backgroundWorkPending === true,
    startedAt: typeof obj.startedAt === "string" ? obj.startedAt : null,
    createdAt: typeof obj.createdAt === "string" ? obj.createdAt : fallbackCreatedAt,
  };
}

/**
 * Reconciles `snapshot.activeRuns` entries belonging to `channelId` against the latest
 * `GET /api/v0/channels/:id/activity` poll result, preserving runs on other channels.
 */
export function reconcileActiveRunsForChannel(
  current: ActiveRunSummary[],
  channelId: string,
  polledRuns: ChannelActivityRun[],
): ActiveRunSummary[] {
  const existingById = new Map(current.map((r) => [r.id, r]));
  const existingForChannel = current.filter((r) => r.channelId === channelId);
  const nextForChannel: ActiveRunSummary[] = [];
  const seen = new Set<string>();

  for (const run of polledRuns) {
    if (run.channelId !== channelId || !isActiveRunStatus(run.status)) continue;
    if (!run.runId || !run.botId || seen.has(run.runId)) continue;
    seen.add(run.runId);
    const prev = existingById.get(run.runId);
    nextForChannel.push({
      id: run.runId,
      botId: run.botId,
      channelId,
      origin: run.origin ?? prev?.origin ?? "user",
      status: run.status,
      backgroundWorkPending: prev?.backgroundWorkPending ?? false,
      startedAt: run.startedAt ?? prev?.startedAt ?? null,
      createdAt: run.createdAt || prev?.createdAt || new Date().toISOString(),
    });
  }

  if (
    existingForChannel.length === nextForChannel.length &&
    existingForChannel.every((prev, idx) => {
      const next = nextForChannel[idx];
      return (
        next &&
        prev.id === next.id &&
        prev.botId === next.botId &&
        prev.status === next.status &&
        prev.origin === next.origin
      );
    })
  ) {
    return current;
  }

  return [...current.filter((r) => r.channelId !== channelId), ...nextForChannel];
}

export function shouldRefreshWorkspaceForEvents(events: WireProductEvent[]): boolean {
  return events.some((ev) => !isPureRunStateEvent(ev) && ROSTER_REFRESH_TOPICS.has(ev.topic));
}

function maxDecimalCursor(a: string, b: string): string {
  const validA = /^\d+$/.test(a);
  const validB = /^\d+$/.test(b);
  if (validA && validB) {
    return BigInt(a) >= BigInt(b) ? a : b;
  }
  return validA ? a : b;
}

/**
 * Pure incremental state merger for incoming `WireProductEvent` batches.
 * Keeps snapshot cursor monotonic and updates bot/channel/latestMessage projections cleanly.
 */
export function applyEventsToSnapshot(
  current: ClientBootstrapSnapshot,
  events: WireProductEvent[],
): ClientBootstrapSnapshot {
  if (events.length === 0) {
    return current;
  }

  let nextCursor = current.cursor;
  let bots: BotSummary[] = current.bots;
  let channels: ChannelSummary[] = current.channels;
  let latestMessages = current.latestMessages;
  let activeRuns: ActiveRunSummary[] = current.activeRuns;

  for (const ev of events) {
    if (/^\d+$/.test(ev.sequence)) {
      if (BigInt(ev.sequence) > BigInt(nextCursor || "0")) {
        nextCursor = ev.sequence;
      }
    }

    if (ev.topic === "bot.created") {
      const botId = String(ev.payload.botId ?? ev.entityId ?? "");
      const name = typeof ev.payload.name === "string" ? ev.payload.name.trim() : "";
      const dmChannelId = typeof ev.payload.channelId === "string" ? ev.payload.channelId : "";
      if (botId && name && !bots.some((b) => b.id === botId)) {
        const createdBot: BotSummary = {
          id: botId,
          dmChannelId: dmChannelId || null,
          name,
          title: typeof ev.payload.title === "string" ? ev.payload.title : null,
          description: typeof ev.payload.description === "string" ? ev.payload.description : null,
          icon: typeof ev.payload.icon === "string" ? ev.payload.icon : null,
          color: typeof ev.payload.color === "string" ? ev.payload.color : null,
          avatarUrl: typeof ev.payload.avatarUrl === "string" ? ev.payload.avatarUrl : null,
          isPrimary: ev.payload.isPrimary === true,
          status: typeof ev.payload.status === "string" ? ev.payload.status : "active",
          spaceType:
            ev.payload.spaceType === "enterprise" ? "enterprise" : current.spaceContext.spaceType,
          enterpriseLifecycle:
            typeof ev.payload.enterpriseLifecycle === "string"
              ? ev.payload.enterpriseLifecycle
              : "active",
          ownershipEpoch:
            typeof ev.payload.ownershipEpoch === "number" ? ev.payload.ownershipEpoch : 1,
          notifyLevel:
            typeof ev.payload.notifyLevel === "string" ? ev.payload.notifyLevel : "every_message",
          updatedAt: ev.createdAt,
        };
        bots = [...bots, createdBot];
      }
      if (dmChannelId && !channels.some((c) => c.id === dmChannelId)) {
        channels = [
          ...channels,
          {
            id: dmChannelId,
            kind: "bot_dm",
            name: name || null,
            groupMode: "direct",
            notificationsMuted: false,
            hiddenFromSidebar: false,
            updatedAt: ev.createdAt,
          },
        ];
      }
    } else if (
      ev.topic === "bot.updated" ||
      ev.topic === "bot.status_changed" ||
      ev.topic === "bot.ready" ||
      ev.topic === "bot.state.updated"
    ) {
      if (ev.topic === "bot.state.updated" && "run" in ev.payload) {
        const parsedRun = parseRunSummaryPayload(ev.payload.run, ev.createdAt);
        if (parsedRun) {
          if (isActiveRunStatus(parsedRun.status)) {
            const exists = activeRuns.some((r) => r.id === parsedRun.id);
            activeRuns = exists
              ? activeRuns.map((r) => (r.id === parsedRun.id ? parsedRun : r))
              : [...activeRuns, parsedRun];
          } else {
            activeRuns = activeRuns.filter((r) => r.id !== parsedRun.id);
          }
        }
      }
      const botId = String(ev.payload.botId ?? ev.entityId ?? "");
      if (botId && !isPureRunStateEvent(ev)) {
        bots = bots.map((b) => {
          if (b.id !== botId) return b;
          return {
            ...b,
            status: typeof ev.payload.status === "string" ? ev.payload.status : b.status,
            name: typeof ev.payload.name === "string" ? ev.payload.name : b.name,
            title:
              "title" in ev.payload
                ? typeof ev.payload.title === "string"
                  ? ev.payload.title
                  : null
                : b.title,
            description:
              "description" in ev.payload
                ? typeof ev.payload.description === "string"
                  ? ev.payload.description
                  : null
                : b.description,
            icon:
              "icon" in ev.payload
                ? typeof ev.payload.icon === "string"
                  ? ev.payload.icon
                  : null
                : b.icon,
            color:
              "color" in ev.payload
                ? typeof ev.payload.color === "string"
                  ? ev.payload.color
                  : null
                : b.color,
            avatarUrl:
              "avatarUrl" in ev.payload
                ? typeof ev.payload.avatarUrl === "string"
                  ? ev.payload.avatarUrl
                  : null
                : b.avatarUrl,
            hasAvatar:
              typeof ev.payload.hasAvatar === "boolean" ? ev.payload.hasAvatar : b.hasAvatar,
            voice:
              "voice" in ev.payload
                ? typeof ev.payload.voice === "string"
                  ? ev.payload.voice
                  : null
                : b.voice,
            targetComputerId:
              "targetComputerId" in ev.payload
                ? typeof ev.payload.targetComputerId === "string"
                  ? ev.payload.targetComputerId
                  : null
                : b.targetComputerId,
            imageGenerationEnabled:
              typeof ev.payload.imageGenerationEnabled === "boolean"
                ? ev.payload.imageGenerationEnabled
                : b.imageGenerationEnabled,
            isPrimary:
              typeof ev.payload.isPrimary === "boolean" ? ev.payload.isPrimary : b.isPrimary,
            notifyLevel:
              typeof ev.payload.notifyLevel === "string" ? ev.payload.notifyLevel : b.notifyLevel,
            notificationsEnabled:
              typeof ev.payload.notifyLevel === "string"
                ? ev.payload.notifyLevel !== "off"
                : b.notificationsEnabled,
            updatedAt: ev.createdAt,
          };
        });
      }
    } else if (
      ev.topic === "run.cancelled" ||
      ev.topic === "run.interrupted" ||
      ev.topic === "run.priority_interrupted" ||
      ev.topic === "request.stopped"
    ) {
      const runId =
        typeof ev.payload.runId === "string"
          ? ev.payload.runId
          : ev.topic.startsWith("run.") && typeof ev.entityId === "string"
            ? ev.entityId
            : "";
      if (runId) {
        activeRuns = activeRuns.filter((r) => r.id !== runId);
      }
    } else if (ev.topic === "bot.archived") {
      const botId = String(ev.payload.botId ?? ev.entityId ?? "");
      if (botId) {
        bots = bots.filter((b) => b.id !== botId);
        activeRuns = activeRuns.filter((r) => r.botId !== botId);
      }
    } else if (ev.topic === "channel.deleted") {
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      if (channelId) {
        channels = channels.filter((c) => c.id !== channelId);
      }
    } else if (ev.topic === "channel.cleared") {
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      if (channelId) {
        latestMessages = latestMessages.filter((m) => m.channelId !== channelId);
        activeRuns = activeRuns.filter((r) => r.channelId !== channelId);
        channels = channels.map((c) =>
          c.id === channelId ? { ...c, updatedAt: ev.createdAt } : c,
        );
      }
    } else if (ev.topic === "channel.renamed" || ev.topic === "channel.profile.updated") {
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      if (channelId) {
        channels = channels.map((c) =>
          c.id === channelId
            ? {
                ...c,
                name: typeof ev.payload.name === "string" ? ev.payload.name : c.name,
                updatedAt: ev.createdAt,
              }
            : c,
        );
      }
    } else if (ev.topic === "channel.notification_mute.updated") {
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      if (channelId && typeof ev.payload.muted === "boolean") {
        channels = channels.map((c) =>
          c.id === channelId
            ? { ...c, notificationsMuted: ev.payload.muted as boolean, updatedAt: ev.createdAt }
            : c,
        );
      }
    } else if (ev.topic === "channel.sidebar_visibility.updated") {
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      if (channelId && typeof ev.payload.hidden === "boolean") {
        channels = channels.map((c) =>
          c.id === channelId
            ? { ...c, hiddenFromSidebar: ev.payload.hidden as boolean, updatedAt: ev.createdAt }
            : c,
        );
      }
    } else if (ev.topic === "channel.message.created") {
      if (ev.payload.kind === "agent_dm") continue;
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      const content = typeof ev.payload.content === "string" ? ev.payload.content : null;
      const id = String(ev.payload.messageId ?? ev.payload.id ?? `ev-${ev.sequence}`);
      // A2A projections and content-less events only bump ordering; they must not blank the
      // sidebar preview of the channel's real latest message.
      if (channelId && (content === null || ev.payload.a2a === true)) {
        channels = channels.map((c) =>
          c.id === channelId ? { ...c, updatedAt: ev.createdAt } : c,
        );
      } else if (channelId && content !== null) {
        const updated = {
          id,
          sequence: ev.sequence,
          channelId,
          senderKind: String(ev.payload.senderKind ?? "bot"),
          senderBotId: typeof ev.payload.senderBotId === "string" ? ev.payload.senderBotId : null,
          status: String(ev.payload.status ?? "completed"),
          content,
          createdAt: ev.createdAt,
        };
        const exists = latestMessages.some((m) => m.channelId === channelId);
        latestMessages = exists
          ? latestMessages.map((m) => (m.channelId === channelId ? updated : m))
          : [updated, ...latestMessages];

        channels = channels.map((c) =>
          c.id === channelId ? { ...c, updatedAt: ev.createdAt } : c,
        );
      }
    }
  }

  return {
    ...current,
    cursor: nextCursor,
    bots,
    channels,
    latestMessages,
    activeRuns,
  };
}

export function WorkspaceProvider({ children }: { children: ReactNode }) {
  const {
    session,
    api,
    bridge,
    handleUnauthorized,
    setEnterprisePaused,
    markEnterpriseInstanceUnassigned,
  } = useAuth();

  const [snapshot, setSnapshot] = useState<ClientBootstrapSnapshot | null>(null);
  const [activity, setActivity] = useState<ActivityPanelOverview | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [cursor, setCursor] = useState("0");
  const [transport, setTransport] = useState<StreamTransport>("disconnected");
  const [reconnectSeq, setReconnectSeq] = useState(0);
  const [recentEvents, setRecentEvents] = useState<WireProductEvent[]>([]);

  const [activeSection, setActiveSection] = useState<WorkspaceNavSection>("chat");
  const [selectedBotId, setSelectedBotId] = useState<string | null>(null);
  const [selectedChannelId, setSelectedChannelId] = useState<string | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [searching, setSearching] = useState(false);
  const { channels: serverUnread, refreshUnread } = useChannelUnread(
    api,
    session?.mode === "live" ? session.authScope : undefined,
  );
  // Keep the previous local counters only for servers without the unread snapshot.
  const [legacyUnread, setLegacyUnread] = useState<Record<string, number>>({});
  const hasServerUnread = useRef(false);
  hasServerUnread.current = serverUnread !== undefined;
  const unreadByChannel = useMemo(
    () =>
      serverUnread
        ? Object.fromEntries(Object.entries(serverUnread).map(([id, state]) => [id, state.count]))
        : legacyUnread,
    [serverUnread, legacyUnread],
  );
  const clearLegacyUnread = useCallback((channelId: string) => {
    setLegacyUnread((prev) => {
      if (!prev[channelId]) return prev;
      const next = { ...prev };
      delete next[channelId];
      return next;
    });
  }, []);
  const [channelEventSeq, setChannelEventSeq] = useState<Record<string, number>>({});
  const [clearedChannelSeq, setClearedChannelSeq] = useState<Record<string, number>>({});
  const [goalEventSeq, setGoalEventSeq] = useState(0);
  const [pluginEventSeq, setPluginEventSeq] = useState(0);
  const [enterpriseEventSeq, setEnterpriseEventSeq] = useState(0);
  const [projectKnowledgeEventSeq, setProjectKnowledgeEventSeq] = useState(0);
  const [projectKnowledgeEventSeqByProject, setProjectKnowledgeEventSeqByProject] = useState<
    Record<string, number>
  >({});
  const [projectScheduleEventSeq, setProjectScheduleEventSeq] = useState(0);
  const [routineEventSeq, setRoutineEventSeq] = useState(0);
  const [preferencesEventSeq, setPreferencesEventSeq] = useState(0);
  const [timeZoneEventSeq, setTimeZoneEventSeq] = useState(0);
  const [latestTimeZone, setLatestTimeZone] = useState<UserTimeZoneView | null>(null);
  const [botTasksByBot, setBotTasksByBot] = useState<Record<string, BotTaskView[]>>({});
  const [sideChatsByBot, setSideChatsByBot] = useState<Record<string, SideChatView[]>>({});
  const [activeSideChatByBot, setActiveSideChatByBot] = useState<Record<string, string | null>>({});
  const [parallelTasksUnsupported, setParallelTasksUnsupported] = useState(false);
  const [sideChatsUnsupported, setSideChatsUnsupported] = useState(false);
  const [taskEventSeq, setTaskEventSeq] = useState(0);
  const [sideChatEventSeq, setSideChatEventSeq] = useState(0);
  const sideChatsByBotRef = useRef<Record<string, SideChatView[]>>({});
  sideChatsByBotRef.current = sideChatsByBot;

  const streamRef = useRef<EventStreamClient | null>(null);
  const snapshotRef = useRef<ClientBootstrapSnapshot | null>(null);
  const liveSyncedRef = useRef(false);
  const cursorRef = useRef("0");
  const loadErrorRef = useRef<string | null>(null);
  const transportRef = useRef<StreamTransport>("disconnected");
  const sessionKeyRef = useRef<string | null>(null);
  const refreshInFlightRef = useRef<Promise<string> | null>(null);
  const rosterSyncQueuedRef = useRef(false);
  const selectedBotRef = useRef<string | null>(null);
  const selectedChannelRef = useRef<string | null>(null);
  const activeSectionRef = useRef<WorkspaceNavSection>("chat");
  // Desktop notifications are always on and only fire while the window is unfocused; the
  // settings toggles were removed, so stored preferences no longer override this.
  const notifyConfigRef = useRef<{ enabled: boolean; onlyWhenUnfocused: boolean }>({
    enabled: true,
    onlyWhenUnfocused: true,
  });

  const sessionKey = session ? `${session.mode}:${session.authScope}` : null;
  sessionKeyRef.current = sessionKey;
  snapshotRef.current = snapshot;
  cursorRef.current = cursor;
  loadErrorRef.current = loadError;
  transportRef.current = transport;
  selectedBotRef.current = selectedBotId;
  selectedChannelRef.current = selectedChannelId;
  activeSectionRef.current = activeSection;

  const refreshSnapshot = useCallback(
    async (options?: { silent?: boolean; resetCursor?: boolean }): Promise<string> => {
      if (!api || !session) {
        return "0";
      }
      const resetCursor = options?.resetCursor === true;
      if (refreshInFlightRef.current) {
        if (!resetCursor) {
          return refreshInFlightRef.current;
        }
        await refreshInFlightRef.current.catch(() => {});
      }

      const silent = options?.silent === true;
      const expectedSessionKey = `${session.mode}:${session.authScope}`;
      const task = (async () => {
        if (!silent) {
          setLoading(true);
        }
        try {
          const [snap, panel] = await Promise.all([
            api.getClientBootstrap(),
            api.getActivityPanel().catch(() => null),
          ]);
          if (sessionKeyRef.current !== expectedSessionKey) {
            return "0";
          }
          const wasOfflineOrCached =
            loadErrorRef.current !== null ||
            (!liveSyncedRef.current && snapshotRef.current !== null);
          // Authoritative server cursor must replace any stale/ahead local cursor on first live
          // sync or explicit `snapshot.required` recovery; otherwise `cursor_ahead` loops forever.
          const mergedCursor =
            resetCursor || !liveSyncedRef.current
              ? snap.cursor
              : maxDecimalCursor(snap.cursor, cursorRef.current);
          const normalizedSnap =
            mergedCursor === snap.cursor ? snap : { ...snap, cursor: mergedCursor };
          liveSyncedRef.current = true;
          refreshUnread();
          snapshotRef.current = normalizedSnap;
          cursorRef.current = mergedCursor;
          loadErrorRef.current = null;
          if (session.mode === "live") {
            writeCachedWorkspaceSnapshot(session.authScope, normalizedSnap);
          }
          setSnapshot(normalizedSnap);
          setLoadError(null);
          if (panel) {
            setActivity(panel);
          }
          setCursor(mergedCursor);
          if (session.spaceKind === "enterprise") {
            setEnterprisePaused(false);
          }
          const initialBot = normalizedSnap.bots[0] ?? null;
          const activeBot =
            (selectedBotRef.current
              ? normalizedSnap.bots.find((b) => b.id === selectedBotRef.current)
              : null) ?? initialBot;
          setSelectedBotId((prev) =>
            prev && normalizedSnap.bots.some((b) => b.id === prev)
              ? prev
              : (initialBot?.id ?? null),
          );
          setSelectedChannelId((prev) => {
            if (
              prev &&
              (normalizedSnap.channels.some((c) => c.id === prev) ||
                normalizedSnap.bots.some((b) => b.id === prev))
            ) {
              return prev;
            }
            if (activeBot) return resolveBotDirectChannelId(activeBot, normalizedSnap);
            return normalizedSnap.channels[0]?.id ?? null;
          });
          if (wasOfflineOrCached) {
            setReconnectSeq((n) => n + 1);
            streamRef.current?.updateCursor(mergedCursor);
            if (transportRef.current === "disconnected") {
              streamRef.current?.nudgeReconnect();
            }
          }
          return mergedCursor;
        } catch (err) {
          if (sessionKeyRef.current !== expectedSessionKey) {
            return "0";
          }
          const message = err instanceof Error ? err.message : "Failed to load workspace";
          loadErrorRef.current = message;
          setLoadError(message);
          if (session.spaceKind === "enterprise") {
            if (isEmployeeInstanceUnassignedError(err)) {
              markEnterpriseInstanceUnassigned(err);
              return cursorRef.current;
            }
            // Enterprise Fail-Closed: pause workspace and never fall back to personal server
            setEnterprisePaused(true);
          }
          return cursorRef.current;
        } finally {
          if (!silent && sessionKeyRef.current === expectedSessionKey) {
            setLoading(false);
          }
        }
      })().finally(() => {
        if (refreshInFlightRef.current === task) {
          refreshInFlightRef.current = null;
        }
        if (rosterSyncQueuedRef.current && sessionKeyRef.current === expectedSessionKey) {
          rosterSyncQueuedRef.current = false;
          void refreshSnapshot({ silent: true });
        }
      });

      refreshInFlightRef.current = task;
      return task;
    },
    [api, session, setEnterprisePaused, markEnterpriseInstanceUnassigned, refreshUnread],
  );

  const scheduleRosterRefresh = useCallback(() => {
    if (refreshInFlightRef.current) {
      rosterSyncQueuedRef.current = true;
      return;
    }
    void refreshSnapshot({ silent: true });
  }, [refreshSnapshot]);

  const reconcileChannelActiveRuns = useCallback(
    (channelId: string, runs: ChannelActivityRun[]) => {
      setSnapshot((prev) => {
        if (!prev) return prev;
        const nextActiveRuns = reconcileActiveRunsForChannel(prev.activeRuns, channelId, runs);
        if (nextActiveRuns === prev.activeRuns) return prev;
        const next = { ...prev, activeRuns: nextActiveRuns };
        if (session?.mode === "live") {
          writeCachedWorkspaceSnapshot(session.authScope, next);
        }
        return next;
      });
    },
    [session?.authScope, session?.mode],
  );

  useEffect(() => {
    resetMemoryEventState();
  }, [session?.authScope]);

  const markChannelCleared = useCallback(
    (channelId: string) => {
      if (!channelId) return;
      if (session?.authScope) {
        writeCachedChannelDetail(session.authScope, { channelId, messages: [] });
      }
      setSnapshot((prev) => {
        if (!prev) return prev;
        const next: ClientBootstrapSnapshot = {
          ...prev,
          latestMessages: prev.latestMessages.filter((m) => m.channelId !== channelId),
          activeRuns: prev.activeRuns.filter((r) => r.channelId !== channelId),
        };
        if (session?.mode === "live") {
          writeCachedWorkspaceSnapshot(session.authScope, next);
        }
        return next;
      });
      refreshUnread();
      clearLegacyUnread(channelId);
      const nextSeq = Date.now();
      setChannelEventSeq((prev) => ({
        ...prev,
        [channelId]: Math.max((prev[channelId] ?? 0) + 1, nextSeq),
      }));
      setClearedChannelSeq((prev) => ({
        ...prev,
        [channelId]: Math.max((prev[channelId] ?? 0) + 1, nextSeq),
      }));
    },
    [session?.authScope, session?.mode, refreshUnread, clearLegacyUnread],
  );

  const isCollectionRouteMissing = (err: unknown): boolean =>
    err instanceof BotSeatApiError &&
    err.status === 404 &&
    err.code !== "bot_not_found" &&
    err.code !== "task_not_found" &&
    err.code !== "side_chat_not_found";

  const refreshBotTasks = useCallback(
    async (botId: string) => {
      if (!api?.listBotTasks || !botId) return;
      try {
        const list = await api.listBotTasks(botId, { includeCompleted: true, limit: 30 });
        setParallelTasksUnsupported(false);
        setBotTasksByBot((prev) => ({ ...prev, [botId]: list }));
      } catch (err) {
        if (isCollectionRouteMissing(err)) {
          setParallelTasksUnsupported(true);
        }
      }
    },
    [api],
  );

  const refreshSideChats = useCallback(
    async (botId: string) => {
      if (!api?.listSideChats || !botId) return;
      try {
        const list = await api.listSideChats(botId);
        setSideChatsUnsupported(false);
        setSideChatsByBot((prev) => ({ ...prev, [botId]: list }));
        setActiveSideChatByBot((prev) => {
          const cur = prev[botId];
          if (cur && !list.some((sc) => sc.channelId === cur)) {
            return { ...prev, [botId]: null };
          }
          return prev;
        });
      } catch (err) {
        if (isCollectionRouteMissing(err)) {
          setSideChatsUnsupported(true);
        }
      }
    },
    [api],
  );

  const openSideChat = useCallback(
    (botId: string, channelId: string) => {
      setSelectedBotId(botId);
      setActiveSection("chat");
      setActiveSideChatByBot((prev) => ({ ...prev, [botId]: channelId }));
      clearLegacyUnread(channelId);
      const existing = (sideChatsByBotRef.current[botId] ?? []).find(
        (sc) => sc.channelId === channelId,
      );
      if (existing && !existing.isOpen && api?.updateSideChat) {
        void api
          .updateSideChat(botId, channelId, { isOpen: true })
          .then((updated) => {
            setSideChatsByBot((prev) => ({
              ...prev,
              [botId]: (prev[botId] ?? []).map((sc) =>
                sc.channelId === channelId ? updated : sc,
              ),
            }));
          })
          .catch(() => {});
      }
    },
    [api, clearLegacyUnread],
  );

  const returnToPrimaryDm = useCallback((botId: string) => {
    setSelectedBotId(botId);
    setActiveSection("chat");
    setActiveSideChatByBot((prev) => ({ ...prev, [botId]: null }));
    const snap = snapshotRef.current;
    const bot = snap?.bots.find((b) => b.id === botId);
    if (bot) {
      setSelectedChannelId(resolveBotDirectChannelId(bot, snap));
    }
  }, []);

  const createSideChat = useCallback(
    async (
      botId: string,
      input?: Partial<CreateSideChatInput> & { quotedReply?: ChatDraftReply | null },
    ): Promise<SideChatView | null> => {
      if (!api?.createSideChat || !botId) return null;
      const clientId =
        input?.clientId?.trim() ||
        `sc-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const res = await api.createSideChat(botId, {
        clientId,
        name: input?.name ?? null,
        initialMessage: input?.initialMessage ?? null,
      });
      if (input?.quotedReply) {
        writeChatDraft(
          session?.authScope ?? "default",
          `channel:${res.sideChat.channelId}`,
          { text: "", replyTo: input.quotedReply },
          { bridge },
        );
      }
      setSideChatsUnsupported(false);
      setSideChatsByBot((prev) => {
        const list = prev[botId] ?? [];
        const exists = list.some((sc) => sc.channelId === res.sideChat.channelId);
        return {
          ...prev,
          [botId]: exists
            ? list.map((sc) =>
                sc.channelId === res.sideChat.channelId ? res.sideChat : sc,
              )
            : [res.sideChat, ...list],
        };
      });
      setSelectedBotId(botId);
      setActiveSection("chat");
      setActiveSideChatByBot((prev) => ({ ...prev, [botId]: res.sideChat.channelId }));
      return res.sideChat;
    },
    [api, bridge, session?.authScope],
  );

  const renameSideChat = useCallback(
    async (botId: string, channelId: string, name: string): Promise<SideChatView | null> => {
      if (!api?.updateSideChat || !botId || !channelId) return null;
      const trimmed = name.trim();
      if (!trimmed) return null;
      const updated = await api.updateSideChat(botId, channelId, { name: trimmed });
      setSideChatsByBot((prev) => ({
        ...prev,
        [botId]: (prev[botId] ?? []).map((sc) =>
          sc.channelId === channelId ? updated : sc,
        ),
      }));
      return updated;
    },
    [api],
  );

  const closeSideChat = useCallback(
    async (botId: string, channelId: string): Promise<void> => {
      setActiveSideChatByBot((prev) =>
        prev[botId] === channelId ? { ...prev, [botId]: null } : prev,
      );
      if (!api?.updateSideChat || !botId || !channelId) return;
      try {
        const updated = await api.updateSideChat(botId, channelId, { isOpen: false });
        setSideChatsByBot((prev) => ({
          ...prev,
          [botId]: (prev[botId] ?? []).map((sc) =>
            sc.channelId === channelId ? updated : sc,
          ),
        }));
      } catch {
        void refreshSideChats(botId);
      }
    },
    [api, refreshSideChats],
  );

  const deleteSideChat = useCallback(
    async (botId: string, channelId: string): Promise<void> => {
      if (!api?.deleteSideChat || !botId || !channelId) return;
      await api.deleteSideChat(botId, channelId);
      clearChatDraft(session?.authScope ?? "default", `channel:${channelId}`, { bridge });
      setSideChatsByBot((prev) => ({
        ...prev,
        [botId]: (prev[botId] ?? []).filter((sc) => sc.channelId !== channelId),
      }));
      setActiveSideChatByBot((prev) =>
        prev[botId] === channelId ? { ...prev, [botId]: null } : prev,
      );
      void refreshBotTasks(botId);
    },
    [api, bridge, refreshBotTasks, session?.authScope],
  );

  const createQuickTask = useCallback(
    async (botId: string, input: CreateQuickTaskInput): Promise<BotTaskView | null> => {
      if (!api?.createQuickTask || !botId) return null;
      const res = await api.createQuickTask(botId, input);
      setParallelTasksUnsupported(false);
      setBotTasksByBot((prev) => {
        const list = prev[botId] ?? [];
        const exists = list.some((t) => t.id === res.task.id);
        return {
          ...prev,
          [botId]: exists
            ? list.map((t) => (t.id === res.task.id ? res.task : t))
            : [res.task, ...list],
        };
      });
      return res.task;
    },
    [api],
  );

  const deleteBotTask = useCallback(
    async (botId: string, taskId: string): Promise<void> => {
      if (!botId || !taskId) return;
      clearChatDraft(session?.authScope ?? "default", `task:${taskId}`, { bridge });
      setBotTasksByBot((prev) => ({
        ...prev,
        [botId]: (prev[botId] ?? []).filter((t) => t.id !== taskId),
      }));
      if (!api?.deleteBotTask) return;
      try {
        await api.deleteBotTask(botId, taskId);
      } catch {
        void refreshBotTasks(botId);
      }
    },
    [api, bridge, refreshBotTasks, session?.authScope],
  );

  const clearFinishedBotTasks = useCallback(
    async (botId: string): Promise<void> => {
      if (!botId) return;
      const scope = session?.authScope ?? "default";
      setBotTasksByBot((prev) => {
        const list = prev[botId] ?? [];
        for (const t of list) {
          if (t.status === "completed" || t.status === "failed" || t.status === "cancelled") {
            clearChatDraft(scope, `task:${t.id}`, { bridge });
          }
        }
        return {
          ...prev,
          [botId]: list.filter(
            (t) => t.status !== "completed" && t.status !== "failed" && t.status !== "cancelled",
          ),
        };
      });
      if (!api?.clearFinishedBotTasks) return;
      try {
        await api.clearFinishedBotTasks(botId);
      } catch {
        void refreshBotTasks(botId);
      }
    },
    [api, bridge, refreshBotTasks, session?.authScope],
  );

  const nudgeReconnect = useCallback(() => {
    streamRef.current?.nudgeReconnect();
    void refreshSnapshot();
  }, [refreshSnapshot]);

  // Clear all memory caches immediately whenever session/space changes (strict isolation),
  // hydrate from per-scope local cache when available so offline reloads preserve existing
  // workspace data, then load the live bootstrap snapshot and auto-retry every 3s until synced.
  useEffect(() => {
    streamRef.current?.stop();
    streamRef.current = null;
    refreshInFlightRef.current = null;
    rosterSyncQueuedRef.current = false;
    liveSyncedRef.current = false;
    loadErrorRef.current = null;

    const cached =
      session && api && session.mode === "live"
        ? readCachedWorkspaceSnapshot(session.authScope)
        : null;
    const cachedInitialBot = cached?.bots[0] ?? null;
    const cachedInitialChannelId = cachedInitialBot
      ? resolveBotDirectChannelId(cachedInitialBot, cached)
      : (cached?.channels[0]?.id ?? null);

    snapshotRef.current = cached;
    cursorRef.current = cached?.cursor ?? "0";
    setSnapshot(cached);
    setActivity(null);
    setLoadError(null);
    setRecentEvents([]);
    setSelectedBotId(cachedInitialBot?.id ?? null);
    setSelectedChannelId(cachedInitialChannelId);
    setSearchHits([]);
    setLegacyUnread({});
    setChannelEventSeq({});
    setBotTasksByBot({});
    setSideChatsByBot({});
    setActiveSideChatByBot({});
    setParallelTasksUnsupported(false);
    setSideChatsUnsupported(false);
    setCursor(cached?.cursor ?? "0");
    setTransport("disconnected");
    setReconnectSeq(0);

    if (!session || !api) {
      return;
    }

    let cancelled = false;
    let retryTimer: ReturnType<typeof setTimeout> | null = null;

    const clearTimer = () => {
      if (retryTimer !== null) {
        clearTimeout(retryTimer);
        retryTimer = null;
      }
    };

    const attemptBootstrap = async () => {
      if (cancelled || liveSyncedRef.current) {
        return;
      }
      await refreshSnapshot();
      if (cancelled || liveSyncedRef.current) {
        return;
      }
      clearTimer();
      retryTimer = setTimeout(() => {
        retryTimer = null;
        void attemptBootstrap();
      }, BOOTSTRAP_RETRY_INTERVAL_MS);
    };

    const nudgeBootstrap = () => {
      if (cancelled || liveSyncedRef.current) {
        return;
      }
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        return;
      }
      clearTimer();
      void attemptBootstrap();
    };

    void attemptBootstrap();
    window.addEventListener("online", nudgeBootstrap);
    window.addEventListener("focus", nudgeBootstrap);
    document.addEventListener("visibilitychange", nudgeBootstrap);

    return () => {
      cancelled = true;
      clearTimer();
      window.removeEventListener("online", nudgeBootstrap);
      window.removeEventListener("focus", nudgeBootstrap);
      document.removeEventListener("visibilitychange", nudgeBootstrap);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session?.authScope, session?.mode]);

  const hasSnapshot = snapshot !== null;

  // Load parallel tasks & temporary sessions for the active bot on selection or reconnect.
  useEffect(() => {
    if (!api || !selectedBotId || !hasSnapshot) return;
    void refreshBotTasks(selectedBotId);
    void refreshSideChats(selectedBotId);
  }, [api, selectedBotId, hasSnapshot, reconnectSeq, refreshBotTasks, refreshSideChats]);

  // Start the live event stream once the initial bootstrap snapshot is ready, and
  // automatically re-sync the snapshot + active views whenever the stream recovers from disconnect.
  useEffect(() => {
    if (!session || !api || !hasSnapshot) {
      return;
    }
    if (session.mode === "demo") {
      setTransport("sse");
      return;
    }

    let cancelled = false;
    let hasConnectedOnce = false;
    let needsReconnectSync = false;

    const client = new EventStreamClient({
      baseUrl: session.serverUrl,
      initialCursor: cursorRef.current,
      getToken: () => session.token,
      callbacks: {
        onEvents: (events) => {
          setSnapshot((prev) => {
            if (!prev) return prev;
            const next = applyEventsToSnapshot(prev, events);
            writeCachedWorkspaceSnapshot(session.authScope, next);
            return next;
          });
          const lastSeq = events[events.length - 1]?.sequence;
          if (lastSeq) {
            cursorRef.current = maxDecimalCursor(lastSeq, cursorRef.current);
            setCursor(cursorRef.current);
          }
          setRecentEvents((prev) => [...events.slice().reverse(), ...prev].slice(0, 30));

          if (shouldRefreshWorkspaceForEvents(events)) {
            scheduleRosterRefresh();
          }

          // Track per-channel live refresh counters, unread counts, and trigger native notifications
          const seqUpdates: Record<string, number> = {};
          let unreadChanged = false;
          const unreadDelta: Record<string, number> = {};
          const clearedChannelIds = new Set<string>();
          let routineChanged = false;
          let timeZoneChanged = false;
          let nextTimeZonePayload: UserTimeZoneView | null = null;
          const taskBotsToRefresh = new Set<string>();
          const sideChatBotsToRefresh = new Set<string>();
          const deletedSideChats: Array<{ botId: string; channelId: string }> = [];

          for (const ev of events) {
            if (ev.topic === "bot_task.updated") {
              const bid =
                typeof ev.payload.botId === "string" && ev.payload.botId
                  ? ev.payload.botId
                  : selectedBotRef.current;
              if (bid) taskBotsToRefresh.add(bid);
              continue;
            }
            if (ev.topic === "side_chat.created" || ev.topic === "side_chat.updated") {
              const bid =
                typeof ev.payload.botId === "string" && ev.payload.botId
                  ? ev.payload.botId
                  : selectedBotRef.current;
              if (bid) sideChatBotsToRefresh.add(bid);
              continue;
            }
            if (ev.topic === "side_chat.deleted") {
              const bid =
                typeof ev.payload.botId === "string" && ev.payload.botId
                  ? ev.payload.botId
                  : (selectedBotRef.current ?? "");
              const cid = String(ev.payload.channelId ?? ev.entityId ?? "");
              if (cid) {
                deletedSideChats.push({ botId: bid, channelId: cid });
              }
              if (bid) {
                sideChatBotsToRefresh.add(bid);
                taskBotsToRefresh.add(bid);
              }
              continue;
            }
            if (ev.topic === "snapshot.required" && selectedBotRef.current) {
              taskBotsToRefresh.add(selectedBotRef.current);
              sideChatBotsToRefresh.add(selectedBotRef.current);
            }
            if (
              ev.topic === "routine.created" ||
              ev.topic === "routine.updated" ||
              ev.topic === "routine.paused" ||
              ev.topic === "routine.resumed" ||
              ev.topic === "routine.deleted" ||
              ev.topic === "snapshot.required"
            ) {
              routineChanged = true;
            }
            if (ev.topic === "settings.time_zone.updated") {
              timeZoneChanged = true;
              const effectiveTz =
                typeof ev.payload.timeZone === "string" && ev.payload.timeZone
                  ? ev.payload.timeZone
                  : "UTC";
              nextTimeZonePayload = {
                detectedTimeZone:
                  typeof ev.payload.detectedTimeZone === "string"
                    ? ev.payload.detectedTimeZone
                    : null,
                overrideTimeZone:
                  typeof ev.payload.overrideTimeZone === "string"
                    ? ev.payload.overrideTimeZone
                    : null,
                timeZone: effectiveTz,
              };
              if (Number(ev.payload.recalculatedRoutineCount ?? 0) > 0) {
                routineChanged = true;
              }
            }
            if (ev.topic === "snapshot.required") {
              timeZoneChanged = true;
            }
            if (
              ev.topic === "memory.changed" ||
              ev.topic === "memory.curation.changed" ||
              ev.topic === "snapshot.required"
            ) {
              dispatchMemoryEvent(ev);
            }
            if (ev.topic === "channel.read") {
              unreadChanged = true;
              continue;
            }
            if (ev.topic === "channel.cleared") {
              unreadChanged = true;
              const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
              if (!channelId) continue;
              const numericSeq = Number(ev.sequence) || Date.now();
              seqUpdates[channelId] = numericSeq;
              clearedChannelIds.add(channelId);
              delete unreadDelta[channelId];
              writeCachedChannelDetail(session.authScope, { channelId, messages: [] });
              continue;
            }
            if (
              ev.topic !== "channel.message.created" &&
              ev.topic !== "channel.message.updated" &&
              ev.topic !== "channel.message.reaction" &&
              ev.topic !== "channel.message.user_reaction"
            ) {
              continue;
            }
            const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
            if (!channelId) continue;

            // Keep temporary session previews, titles, and unread counts fresh when messages arrive in a side chat.
            if (ev.payload.channelKind === "bot_side_chat") {
              const scBotId =
                typeof ev.payload.botId === "string" && ev.payload.botId
                  ? ev.payload.botId
                  : Object.entries(sideChatsByBotRef.current).find(([, list]) =>
                      list.some((sc) => sc.channelId === channelId),
                    )?.[0];
              if (scBotId) sideChatBotsToRefresh.add(scBotId);
            }

            const numericSeq = Number(ev.sequence) || Date.now();
            seqUpdates[channelId] = numericSeq;

            // Card/message state updates and reactions refresh the open timeline without bumping unread or notifications.
            if (
              ev.topic === "channel.message.updated" ||
              ev.topic === "channel.message.reaction" ||
              ev.topic === "channel.message.user_reaction"
            ) {
              continue;
            }

            const senderKind = String(ev.payload.senderKind ?? "bot");
            if (senderKind === "user" || senderKind === "system") continue;
            // Agent-to-agent exchanges refresh the DM timeline but never count as unread or notify.
            if (ev.payload.a2a === true || ev.payload.kind === "agent_dm") continue;

            unreadChanged = true;
            const isViewingChannel =
              activeSectionRef.current === "chat" && selectedChannelRef.current === channelId;
            const docFocused = typeof document !== "undefined" && document.hasFocus();

            if (!hasServerUnread.current && (!isViewingChannel || !docFocused)) {
              unreadDelta[channelId] = (unreadDelta[channelId] ?? 0) + 1;
            }

            // Respect global notification toggle, channel mute flag, and bot notifyLevel
            const snap = snapshotRef.current;
            const chan = snap?.channels.find((c) => c.id === channelId);
            const senderBotId =
              typeof ev.payload.senderBotId === "string" ? ev.payload.senderBotId : null;
            const bot = senderBotId ? snap?.bots.find((b) => b.id === senderBotId) : undefined;
            const muted =
              Boolean(chan?.notificationsMuted) ||
              bot?.notifyLevel === "off" ||
              bot?.notifyLevel === "mute" ||
              bot?.notificationsEnabled === false;

            if (notifyConfigRef.current.enabled && !muted) {
              const title =
                bot?.name ||
                chan?.name ||
                (typeof ev.payload.senderName === "string" ? ev.payload.senderName : "BotSeat");
              const body =
                typeof ev.payload.content === "string" && ev.payload.content.trim()
                  ? ev.payload.content.trim().slice(0, 140)
                  : "New message";
              void bridge.showNotification({
                channelId,
                messageId: typeof ev.payload.id === "string" ? ev.payload.id : undefined,
                title,
                body,
                forceWhenFocused: !notifyConfigRef.current.onlyWhenUnfocused,
              });
            }
          }

          if (events.some(({ topic }) => topic.startsWith("goal.") || topic === "plugin_work.changed")) {
            setGoalEventSeq((n) => n + 1);
          }
          if (
            events.some(
              ({ topic }) =>
                topic.startsWith("enterprise.") && topic !== "enterprise.channel.synced",
            )
          ) {
            setEnterpriseEventSeq((n) => n + 1);
          }
          const knowledgeEvents = events.filter(
            ({ topic }) =>
              topic === "enterprise.project.knowledge_changed" ||
              topic === "project.knowledge_changed",
          );
          if (knowledgeEvents.length > 0) {
            setProjectKnowledgeEventSeq((n) => n + 1);
            const affectedProjectIds = new Set<string>();
            for (const ev of knowledgeEvents) {
              const pid = String(ev.payload.projectId ?? ev.entityId ?? "").trim();
              if (pid) affectedProjectIds.add(pid);
            }
            if (affectedProjectIds.size > 0) {
              setProjectKnowledgeEventSeqByProject((prev) => {
                const next = { ...prev };
                for (const pid of affectedProjectIds) {
                  next[pid] = (next[pid] ?? 0) + 1;
                }
                return next;
              });
            }
          }
          if (
            events.some(
              ({ topic }) =>
                topic === "enterprise.project.schedule_changed" ||
                topic === "project.schedule_changed",
            )
          ) {
            setProjectScheduleEventSeq((n) => n + 1);
          }
          if (events.some(({ topic }) =>
            topic === "settings.preferences.updated" || topic === "notification.presence.changed"
          )) {
            setPreferencesEventSeq((n) => n + 1);
          }
          if (
            events.some(
              ({ topic }) =>
                topic === "plugin.installed" ||
                topic === "plugin.uninstalled" ||
                topic === "plugin.custom_mcp.added" ||
                topic === "plugin.connection.created" ||
                topic === "plugin.connection.ready" ||
                topic === "plugin.connection.disconnected",
            )
          ) {
            setPluginEventSeq((n) => n + 1);
          }
          if (deletedSideChats.length > 0) {
            for (const { channelId } of deletedSideChats) {
              clearChatDraft(session.authScope, `channel:${channelId}`, { bridge });
            }
            setSideChatsByBot((prev) => {
              const next = { ...prev };
              for (const { botId, channelId } of deletedSideChats) {
                if (botId && next[botId]) {
                  next[botId] = next[botId].filter((sc) => sc.channelId !== channelId);
                } else {
                  for (const key of Object.keys(next)) {
                    next[key] = next[key].filter((sc) => sc.channelId !== channelId);
                  }
                }
              }
              return next;
            });
            setActiveSideChatByBot((prev) => {
              let changed = false;
              const next = { ...prev };
              for (const { channelId } of deletedSideChats) {
                for (const key of Object.keys(next)) {
                  if (next[key] === channelId) {
                    next[key] = null;
                    changed = true;
                  }
                }
              }
              return changed ? next : prev;
            });
          }
          if (taskBotsToRefresh.size > 0) {
            setTaskEventSeq((n) => n + 1);
            for (const bid of taskBotsToRefresh) {
              void refreshBotTasks(bid);
            }
          }
          if (sideChatBotsToRefresh.size > 0) {
            setSideChatEventSeq((n) => n + 1);
            for (const bid of sideChatBotsToRefresh) {
              void refreshSideChats(bid);
            }
          }
          if (routineChanged) {
            setRoutineEventSeq((n) => n + 1);
          }
          if (nextTimeZonePayload) {
            setLatestTimeZone(nextTimeZonePayload);
          }
          if (timeZoneChanged) {
            setTimeZoneEventSeq((n) => n + 1);
          }
          if (Object.keys(seqUpdates).length > 0) {
            setChannelEventSeq((prev) => ({ ...prev, ...seqUpdates }));
          }
          if (clearedChannelIds.size > 0) {
            setClearedChannelSeq((prev) => {
              const next = { ...prev };
              for (const cid of clearedChannelIds) {
                next[cid] = Math.max((next[cid] ?? 0) + 1, seqUpdates[cid] ?? Date.now());
              }
              return next;
            });
          }
          if (unreadChanged) refreshUnread();
          if (clearedChannelIds.size > 0 || Object.keys(unreadDelta).length > 0) {
            setLegacyUnread((prev) => {
              const next = { ...prev };
              for (const cid of clearedChannelIds) {
                next[cid] = 0;
              }
              for (const [cid, delta] of Object.entries(unreadDelta)) {
                next[cid] = (next[cid] ?? 0) + delta;
              }
              return next;
            });
          }
        },
        onSnapshotRequired: async () => {
          const freshCursor = await refreshSnapshot({ resetCursor: true });
          if (!cancelled) {
            setReconnectSeq((n) => n + 1);
          }
          return freshCursor;
        },
        onTransportChange: (nextTransport) => {
          setTransport(nextTransport);
          if (nextTransport === "disconnected") {
            if (hasConnectedOnce) {
              needsReconnectSync = true;
            }
            return;
          }

          hasConnectedOnce = true;
          if (needsReconnectSync || loadErrorRef.current !== null || !liveSyncedRef.current) {
            needsReconnectSync = false;
            void refreshSnapshot().then((freshCursor) => {
              if (cancelled) return;
              client.updateCursor(freshCursor);
              setReconnectSeq((n) => n + 1);
            });
          } else if (session.spaceKind === "enterprise") {
            setEnterprisePaused(false);
          }
        },
        onUnauthorized: handleUnauthorized,
        onConnectionError: (err) => {
          needsReconnectSync = true;
          setLoadError(err.message);
          if (session.spaceKind === "enterprise") {
            if (isEmployeeInstanceUnassignedError(err)) {
              client.stop();
              markEnterpriseInstanceUnassigned(err);
              return;
            }
            setEnterprisePaused(true);
          }
        },
      },
    });
    streamRef.current = client;
    client.start();

    const handleWakeup = () => {
      if (cancelled) return;
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      if (transportRef.current === "disconnected" || loadErrorRef.current !== null) {
        client.nudgeReconnect();
      }
    };
    window.addEventListener("online", handleWakeup);
    window.addEventListener("focus", handleWakeup);
    document.addEventListener("visibilitychange", handleWakeup);

    return () => {
      cancelled = true;
      window.removeEventListener("online", handleWakeup);
      window.removeEventListener("focus", handleWakeup);
      document.removeEventListener("visibilitychange", handleWakeup);
      client.stop();
      if (streamRef.current === client) {
        streamRef.current = null;
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session?.authScope, session?.mode, hasSnapshot]);

  const selectBot = useCallback((botId: string) => {
    setSelectedBotId(botId);
    setActiveSection("chat");
    const snap = snapshotRef.current;
    const bot = snap?.bots.find((b) => b.id === botId);
    const targetChannelId = bot ? resolveBotDirectChannelId(bot, snap) : botId;
    setSelectedChannelId(targetChannelId);
    clearLegacyUnread(targetChannelId);
  }, [clearLegacyUnread]);

  const selectChannel = useCallback((channelId: string) => {
    // Resolve temporary session (`bot_side_chat`) BEFORE falling back to bootstrap channels/DM.
    const matchedSideChatEntry = Object.entries(sideChatsByBotRef.current).find(([, list]) =>
      list.some((sc) => sc.channelId === channelId),
    );
    if (matchedSideChatEntry) {
      openSideChat(matchedSideChatEntry[0], channelId);
      return;
    }

    const snap = snapshotRef.current;
    if (snap) {
      const knownChannel = snap.channels.find((c) => c.id === channelId);
      const isKnownBotTarget = snap.bots.some(
        (b) => b.id === channelId || resolveBotDirectChannelId(b, snap) === channelId,
      );
      if (knownChannel?.kind === "agent_dm" || (!knownChannel && !isKnownBotTarget)) {
        return;
      }
      const matchedBot = snap.bots.find((b) => resolveBotDirectChannelId(b, snap) === channelId);
      setSelectedBotId(matchedBot ? matchedBot.id : null);
      if (matchedBot) {
        setActiveSideChatByBot((prev) =>
          prev[matchedBot.id] ? { ...prev, [matchedBot.id]: null } : prev,
        );
      }
    }
    setSelectedChannelId(channelId);
    setActiveSection("chat");
    clearLegacyUnread(channelId);
  }, [clearLegacyUnread, openSideChat]);

  const runSearch = useCallback(
    async (query: string) => {
      if (!api) {
        setSearchHits([]);
        return;
      }
      setSearching(true);
      try {
        const res = await api.search(query);
        setSearchHits(res.hits);
      } catch {
        setSearchHits([]);
      } finally {
        setSearching(false);
      }
    },
    [api],
  );

  const value = useMemo<WorkspaceContextValue>(
    () => ({
      snapshot,
      activity,
      loading,
      loadError,
      cursor,
      transport,
      reconnectSeq,
      recentEvents,
      activeSection,
      selectedBotId,
      selectedChannelId,
      inspectorOpen,
      searchOpen,
      searchHits,
      searching,
      unreadByChannel,
      serverUnread,
      refreshUnread,
      channelEventSeq,
      clearedChannelSeq,
      routineEventSeq,
      goalEventSeq,
      pluginEventSeq,
      enterpriseEventSeq,
      projectKnowledgeEventSeq,
      projectKnowledgeEventSeqByProject,
      projectScheduleEventSeq,
      preferencesEventSeq,
      timeZoneEventSeq,
      latestTimeZone,
      botTasksByBot,
      sideChatsByBot,
      activeSideChatByBot,
      parallelTasksUnsupported,
      sideChatsUnsupported,
      taskEventSeq,
      sideChatEventSeq,
      refreshBotTasks,
      refreshSideChats,
      openSideChat,
      returnToPrimaryDm,
      createSideChat,
      renameSideChat,
      closeSideChat,
      deleteSideChat,
      createQuickTask,
      deleteBotTask,
      clearFinishedBotTasks,
      setActiveSection,
      selectBot,
      selectChannel,
      setInspectorOpen,
      setSearchOpen,
      runSearch,
      refreshSnapshot,
      reconcileChannelActiveRuns,
      markChannelCleared,
      nudgeReconnect,
    }),
    [
      snapshot,
      activity,
      loading,
      loadError,
      cursor,
      transport,
      reconnectSeq,
      recentEvents,
      activeSection,
      selectedBotId,
      selectedChannelId,
      inspectorOpen,
      searchOpen,
      searchHits,
      searching,
      unreadByChannel,
      serverUnread,
      refreshUnread,
      channelEventSeq,
      clearedChannelSeq,
      routineEventSeq,
      goalEventSeq,
      pluginEventSeq,
      enterpriseEventSeq,
      projectKnowledgeEventSeq,
      projectKnowledgeEventSeqByProject,
      projectScheduleEventSeq,
      preferencesEventSeq,
      timeZoneEventSeq,
      latestTimeZone,
      botTasksByBot,
      sideChatsByBot,
      activeSideChatByBot,
      parallelTasksUnsupported,
      sideChatsUnsupported,
      taskEventSeq,
      sideChatEventSeq,
      refreshBotTasks,
      refreshSideChats,
      openSideChat,
      returnToPrimaryDm,
      createSideChat,
      renameSideChat,
      closeSideChat,
      deleteSideChat,
      createQuickTask,
      deleteBotTask,
      clearFinishedBotTasks,
      selectBot,
      selectChannel,
      runSearch,
      refreshSnapshot,
      reconcileChannelActiveRuns,
      markChannelCleared,
      nudgeReconnect,
    ],
  );

  return createElement(WorkspaceContext.Provider, { value }, children);
}

export function useWorkspace(): WorkspaceContextValue {
  const ctx = useContext(WorkspaceContext);
  if (!ctx) {
    throw new Error("useWorkspace must be used within WorkspaceProvider");
  }
  return ctx;
}

export function useOptionalWorkspace(): WorkspaceContextValue | null {
  return useContext(WorkspaceContext);
}
