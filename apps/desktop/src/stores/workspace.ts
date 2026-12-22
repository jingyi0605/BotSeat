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
  const { session, api, handleUnauthorized, setEnterprisePaused } = useAuth();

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
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [searching, setSearching] = useState(false);

  const streamRef = useRef<EventStreamClient | null>(null);

  const refreshSnapshot = useCallback(async (): Promise<string> => {
    if (!api || !session) {
      return "0";
    }
    setLoading(true);
    setLoadError(null);
    try {
      const [snap, panel] = await Promise.all([
        api.getClientBootstrap(),
        api.getActivityPanel().catch(() => null),
      ]);
      setSnapshot(snap);
      if (panel) {
        setActivity(panel);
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
      }
    },
    [snapshot?.channels],
  );

  const selectChannel = useCallback((channelId: string) => {
    setSelectedChannelId(channelId);
    setActiveSection("chat");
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
