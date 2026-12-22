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
import { EventStreamClient, type StreamTransport } from "../lib/event-stream";
import type {
  ActivityPanelOverview,
  BotSummary,
  ChannelSummary,
  ClientBootstrapSnapshot,
  SearchHit,
  WireProductEvent,
} from "../lib/types";
import { useAuth } from "./auth";

export type WorkspaceNavSection =
  | "chat"
  | "outcomes"
  | "inbox"
  | "routines"
  | "library"
  | "plugins"
  | "settings";

export interface WorkspaceContextValue {
  snapshot: ClientBootstrapSnapshot | null;
  activity: ActivityPanelOverview | null;
  loading: boolean;
  loadError: string | null;
  cursor: string;
  transport: StreamTransport;
  recentEvents: WireProductEvent[];
  activeSection: WorkspaceNavSection;
  selectedBotId: string | null;
  selectedChannelId: string | null;
  inspectorOpen: boolean;
  searchOpen: boolean;
  searchHits: SearchHit[];
  searching: boolean;
  unreadByChannel: Record<string, number>;
  channelEventSeq: Record<string, number>;
  setActiveSection: (section: WorkspaceNavSection) => void;
  selectBot: (botId: string) => void;
  selectChannel: (channelId: string) => void;
  setInspectorOpen: (open: boolean) => void;
  setSearchOpen: (open: boolean) => void;
  runSearch: (query: string) => Promise<void>;
  refreshSnapshot: () => Promise<string>;
}

const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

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

  for (const ev of events) {
    if (/^\d+$/.test(ev.sequence)) {
      if (BigInt(ev.sequence) > BigInt(nextCursor || "0")) {
        nextCursor = ev.sequence;
      }
    }

    if (ev.topic === "bot.updated" || ev.topic === "bot.status_changed") {
      const botId = String(ev.payload.botId ?? ev.entityId ?? "");
      const status = typeof ev.payload.status === "string" ? ev.payload.status : undefined;
      if (botId && status) {
        bots = bots.map((b) =>
          b.id === botId ? { ...b, status, updatedAt: ev.createdAt } : b,
        );
      }
    } else if (ev.topic === "channel.message.created") {
      const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
      const content = typeof ev.payload.content === "string" ? ev.payload.content : "";
      const id = String(ev.payload.id ?? `ev-${ev.sequence}`);
      if (channelId) {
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
  };
}

export function WorkspaceProvider({ children }: { children: ReactNode }) {
  const { session, api, bridge, handleUnauthorized, setEnterprisePaused } = useAuth();

  const [snapshot, setSnapshot] = useState<ClientBootstrapSnapshot | null>(null);
  const [activity, setActivity] = useState<ActivityPanelOverview | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [cursor, setCursor] = useState("0");
  const [transport, setTransport] = useState<StreamTransport>("disconnected");
  const [recentEvents, setRecentEvents] = useState<WireProductEvent[]>([]);

  const [activeSection, setActiveSection] = useState<WorkspaceNavSection>("chat");
  const [selectedBotId, setSelectedBotId] = useState<string | null>(null);
  const [selectedChannelId, setSelectedChannelId] = useState<string | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(() => {
    if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
      return !window.matchMedia("(max-width: 1023px)").matches;
    }
    return true;
  });
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [searching, setSearching] = useState(false);
  const [unreadByChannel, setUnreadByChannel] = useState<Record<string, number>>({});
  const [channelEventSeq, setChannelEventSeq] = useState<Record<string, number>>({});

  const streamRef = useRef<EventStreamClient | null>(null);
  const snapshotRef = useRef<ClientBootstrapSnapshot | null>(null);
  const selectedChannelRef = useRef<string | null>(null);
  const activeSectionRef = useRef<WorkspaceNavSection>("chat");
  const notifyConfigRef = useRef<{ enabled: boolean; onlyWhenUnfocused: boolean }>({
    enabled: true,
    onlyWhenUnfocused: true,
  });

  snapshotRef.current = snapshot;
  selectedChannelRef.current = selectedChannelId;
  activeSectionRef.current = activeSection;

  const refreshSnapshot = useCallback(async (): Promise<string> => {
    if (!api || !session) {
      return "0";
    }
    setLoading(true);
    setLoadError(null);
    try {
      const [snap, panel, settingsSnap] = await Promise.all([
        api.getClientBootstrap(),
        api.getActivityPanel().catch(() => null),
        api.getSettingsWorkspace().catch(() => null),
      ]);
      setSnapshot(snap);
      if (panel) {
        setActivity(panel);
      }
      if (settingsSnap?.notifications) {
        notifyConfigRef.current = {
          enabled: settingsSnap.notifications.enabled,
          onlyWhenUnfocused: settingsSnap.notifications.onlyWhenUnfocused,
        };
      }
      setCursor(snap.cursor);
      if (session.spaceKind === "enterprise") {
        setEnterprisePaused(false);
      }
      setSelectedBotId((prev) => prev ?? snap.bots[0]?.id ?? null);
      setSelectedChannelId((prev) => prev ?? snap.channels[0]?.id ?? null);
      return snap.cursor;
    } catch (err) {
      const message = err instanceof Error ? err.message : "Failed to load workspace";
      setLoadError(message);
      if (session.spaceKind === "enterprise") {
        // Enterprise Fail-Closed: pause workspace and never fall back to personal server
        setEnterprisePaused(true);
      }
      return cursor;
    } finally {
      setLoading(false);
    }
  }, [api, session, cursor, setEnterprisePaused]);

  // Clear all memory caches immediately whenever session/space changes (strict isolation)
  useEffect(() => {
    streamRef.current?.stop();
    streamRef.current = null;
    setSnapshot(null);
    setActivity(null);
    setRecentEvents([]);
    setSelectedBotId(null);
    setSelectedChannelId(null);
    setSearchHits([]);
    setUnreadByChannel({});
    setChannelEventSeq({});
    setCursor("0");
    setTransport("disconnected");

    if (!session || !api) {
      return;
    }

    let cancelled = false;
    void refreshSnapshot().then((initialCursor) => {
      if (cancelled) {
        return;
      }
      if (session.mode === "demo") {
        setTransport("sse");
        return;
      }

      const client = new EventStreamClient({
        baseUrl: session.serverUrl,
        initialCursor,
        getToken: () => session.token,
        callbacks: {
          onEvents: (events) => {
            setSnapshot((prev) => (prev ? applyEventsToSnapshot(prev, events) : prev));
            const lastSeq = events[events.length - 1]?.sequence;
            if (lastSeq) {
              setCursor(lastSeq);
            }
            setRecentEvents((prev) => [...events.slice().reverse(), ...prev].slice(0, 30));

            // Track per-channel live refresh counters, unread counts, and trigger native notifications
            const seqUpdates: Record<string, number> = {};
            const unreadDelta: Record<string, number> = {};

            for (const ev of events) {
              if (ev.topic !== "channel.message.created") continue;
              const channelId = String(ev.payload.channelId ?? ev.entityId ?? "");
              if (!channelId) continue;

              const numericSeq = Number(ev.sequence) || Date.now();
              seqUpdates[channelId] = numericSeq;

              const senderKind = String(ev.payload.senderKind ?? "bot");
              if (senderKind === "user") continue;

              const isViewingChannel =
                activeSectionRef.current === "chat" && selectedChannelRef.current === channelId;
              const docFocused = typeof document !== "undefined" && document.hasFocus();

              if (!isViewingChannel || !docFocused) {
                unreadDelta[channelId] = (unreadDelta[channelId] ?? 0) + 1;
              }

              // Respect global notification toggle, channel mute flag, and bot notifyLevel
              const snap = snapshotRef.current;
              const chan = snap?.channels.find((c) => c.id === channelId);
              const senderBotId =
                typeof ev.payload.senderBotId === "string" ? ev.payload.senderBotId : null;
              const bot = senderBotId ? snap?.bots.find((b) => b.id === senderBotId) : undefined;
              const muted = Boolean(chan?.notificationsMuted) || bot?.notifyLevel === "mute";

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

            if (Object.keys(seqUpdates).length > 0) {
              setChannelEventSeq((prev) => ({ ...prev, ...seqUpdates }));
            }
            if (Object.keys(unreadDelta).length > 0) {
              setUnreadByChannel((prev) => {
                const next = { ...prev };
                for (const [cid, delta] of Object.entries(unreadDelta)) {
                  next[cid] = (next[cid] ?? 0) + delta;
                }
                return next;
              });
            }
          },
          onSnapshotRequired: async () => {
            return refreshSnapshot();
          },
          onTransportChange: (nextTransport) => {
            setTransport(nextTransport);
            if (nextTransport !== "disconnected" && session.spaceKind === "enterprise") {
              setEnterprisePaused(false);
            }
          },
          onUnauthorized: handleUnauthorized,
          onConnectionError: () => {
            if (session.spaceKind === "enterprise") {
              setEnterprisePaused(true);
            }
          },
        },
      });
      streamRef.current = client;
      client.start();
    });

    return () => {
      cancelled = true;
      streamRef.current?.stop();
      streamRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [session?.authScope, session?.mode]);

  const selectBot = useCallback(
    (botId: string) => {
      setSelectedBotId(botId);
      setActiveSection("chat");
      const matchingChan = snapshot?.channels.find((c) => c.id.includes(botId.replace(/^bot-/, "")));
      if (matchingChan) {
        setSelectedChannelId(matchingChan.id);
        setUnreadByChannel((prev) => {
          if (!prev[matchingChan.id]) return prev;
          const next = { ...prev };
          delete next[matchingChan.id];
          return next;
        });
      }
    },
    [snapshot?.channels],
  );

  const selectChannel = useCallback((channelId: string) => {
    setSelectedChannelId(channelId);
    setActiveSection("chat");
    setUnreadByChannel((prev) => {
      if (!prev[channelId]) return prev;
      const next = { ...prev };
      delete next[channelId];
      return next;
    });
  }, []);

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
      recentEvents,
      activeSection,
      selectedBotId,
      selectedChannelId,
      inspectorOpen,
      searchOpen,
      searchHits,
      searching,
      unreadByChannel,
      channelEventSeq,
      setActiveSection,
      selectBot,
      selectChannel,
      setInspectorOpen,
      setSearchOpen,
      runSearch,
      refreshSnapshot,
    }),
    [
      snapshot,
      activity,
      loading,
      loadError,
      cursor,
      transport,
      recentEvents,
      activeSection,
      selectedBotId,
      selectedChannelId,
      inspectorOpen,
      searchOpen,
      searchHits,
      searching,
      unreadByChannel,
      channelEventSeq,
      selectBot,
      selectChannel,
      runSearch,
      refreshSnapshot,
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
