import { BotAvatar } from "../components/brand/BotAvatar";
import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  Activity,
  AlertTriangle,
  AudioLines,
  Blocks,
  Building2,
  CalendarClock,
  Check,
  FolderOpen,
  Inbox,
  LogOut,
  MessageSquare,
  Monitor,
  PanelLeft,
  PanelRight,
  RefreshCw,
  Search,
  Settings,
  SlidersHorizontal,
  Target,
  UserRound,
  Wifi,
  WifiOff,
  X,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  CountBadge,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  Modal,
  SearchInput,
  SegmentedControl,
  StatusDot,
  Tooltip,
} from "../components/ui";
import { translate, type AppMessageKey } from "../i18n";
import { ChatView } from "../features/chat/ChatView";
import { DecisionInboxView } from "../features/outcomes/DecisionInboxView";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { AttachmentPreviewModal } from "../features/preview/AttachmentPreviewModal";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import { LiveVoicePanel } from "../features/screen-voice/LiveVoicePanel";
import { VncTakeoverView } from "../features/screen-voice/VncTakeoverView";
import { SettingsView, type SettingsTabId } from "../features/settings/SettingsView";
import { LibraryView } from "../features/workspace/LibraryView";
import { PluginsView } from "../features/workspace/PluginsView";
import { RoutinesView } from "../features/workspace/RoutinesView";
import {
  DEFAULT_IN_APP_SHORTCUTS,
  formatBindingForDisplay,
  matchesShortcutBinding,
  type KeyboardShortcutsView,
} from "../lib/shortcuts";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../lib/theme";
import type { PreviewDocumentTarget } from "../lib/types";
import { useAuth } from "../stores/auth";
import { DurableSendProvider, useDurableSend } from "../stores/durable-send";
import { useWorkspace, type WorkspaceNavSection } from "../stores/workspace";

export interface WorkspaceShellProps {
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onChangeAccent: (accent: AccentColor) => void;
  onToggleGlassDisabled: (disabled: boolean) => void;
}

const AVATAR_TONES = [
  "var(--avatar-indigo)",
  "var(--avatar-amber)",
  "var(--avatar-orchid)",
  "var(--avatar-slate)",
  "var(--avatar-teal)",
];

function decodeBase64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/**
 * Coordinates desktop overlay surfaces (`ScreenBot` and `BotDock`) with the main window's
 * active account scope, snapshot state, transcription API, and workspace-level `DurableSendProvider`.
 */
function DesktopOverlayBridge({
  locale,
  appearance,
}: {
  locale: Locale;
  appearance: AppearanceMode;
}) {
  const { api, bridge, session, isHostedWeb } = useAuth();
  const { snapshot, activity, unreadByChannel, selectBot, setActiveSection } = useWorkspace();
  const durableSend = useDurableSend();

  // Keep latest reactive references in refs so event subscriptions mount ONCE (zero listener leak)
  const latestRef = useRef({ api, session, snapshot, durableSend, selectBot, setActiveSection });
  latestRef.current = { api, session, snapshot, durableSend, selectBot, setActiveSection };

  // Publish active account roster & BotDock state to Rust host
  useEffect(() => {
    if (isHostedWeb || !session || !snapshot) return;
    const bots = snapshot.bots.map((b, idx) => ({
      id: b.id,
      name: b.name,
      title: b.title ?? null,
      isPrimary: idx === 0,
    }));

    void bridge
      .publishScreenBotRoster?.({
        accountScope: session.authScope,
        locale,
        appearance,
        bots,
      })
      .catch(() => {});

    const activeDockBots = snapshot.bots
      .map((b) => {
        const directChan = snapshot.channels.find(
          (c) => c.kind === "direct" && (c.name === b.name || c.id.includes(b.id)),
        );
        const unread = directChan ? (unreadByChannel[directChan.id] ?? 0) : 0;
        const goals =
          activity?.items.filter((it) => it.botName === b.name && it.status === "needs_approval")
            .length ?? 0;
        return {
          id: b.id,
          name: b.name,
          messages: unread,
          goals,
          running: b.status === "running",
          channelId: directChan?.id ?? null,
        };
      })
      .filter((item) => item.messages + item.goals > 0);

    const roster = snapshot.bots.map((b, idx) => ({
      id: b.id,
      name: b.name,
      title: b.title ?? null,
      isPrimary: idx === 0,
      channelId:
        snapshot.channels.find(
          (c) => c.kind === "direct" && (c.name === b.name || c.id.includes(b.id)),
        )?.id ?? null,
    }));

    const actionCount = activity?.needsMeCount ?? 0;
    const reviewCount =
      activity?.items.filter(
        (it) => it.status === "awaiting_acceptance" || it.status === "review",
      ).length ?? 0;

    void bridge
      .publishBotDockState?.({
        accountScope: session.authScope,
        locale,
        appearance,
        bots: activeDockBots,
        roster,
        outcomes:
          actionCount + reviewCount > 0 ? { action: actionCount, review: reviewCount } : null,
        anyRunning: (activity?.runningCount ?? 0) > 0,
      })
      .catch(() => {});
  }, [bridge, isHostedWeb, session, snapshot, activity, unreadByChannel, locale, appearance]);

  // Clear overlays on unmount, sign-out, or page reload to enforce instant accountEpoch revocation
  useEffect(() => {
    if (isHostedWeb) return;
    const clearOverlays = () => {
      void bridge.publishScreenBotRoster?.(null).catch(() => {});
      void bridge.publishBotDockState?.(null).catch(() => {});
    };
    window.addEventListener("beforeunload", clearOverlays);
    return () => {
      window.removeEventListener("beforeunload", clearOverlays);
      clearOverlays();
    };
  }, [bridge, isHostedWeb]);

  // Mount ScreenBot & BotDock listeners ONCE per bridge instance (reads fresh refs inside callbacks)
  useEffect(() => {
    if (isHostedWeb) return;

    const resolveDirectChannelForBot = (botId: string): string | null => {
      const snap = latestRef.current.snapshot;
      if (!snap) return null;
      const bot = snap.bots.find((b) => b.id === botId);
      const direct = snap.channels.find(
        (c) =>
          c.kind === "direct" &&
          (c.id === `chan-${botId}` || c.id.includes(botId) || (bot && c.name === bot.name)),
      );
      return direct?.id ?? null;
    };

    const unsubScreenBot = bridge.subscribeScreenBotEvents?.({
      onOpenChat: (botId) => {
        latestRef.current.selectBot(botId);
        latestRef.current.setActiveSection("chat");
      },
      onTranscribe: (payload) => {
        const curApi = latestRef.current.api;
        if (!curApi) {
          void bridge
            .replyScreenBotTranscription?.({
              shotId: payload.shotId,
              requestId: payload.requestId,
              accountEpoch: payload.accountEpoch,
              ok: false,
              error: "Not signed in",
            })
            .catch(() => {});
          return;
        }
        try {
          const bytes = decodeBase64ToBytes(payload.audioBase64);
          void curApi
            .transcribeAudio(bytes, payload.mimeType)
            .then((res) =>
              bridge.replyScreenBotTranscription?.({
                shotId: payload.shotId,
                requestId: payload.requestId,
                accountEpoch: payload.accountEpoch,
                ok: true,
                text: res.text,
              }),
            )
            .catch((err) =>
              bridge.replyScreenBotTranscription?.({
                shotId: payload.shotId,
                requestId: payload.requestId,
                accountEpoch: payload.accountEpoch,
                ok: false,
                error: err instanceof Error ? err.message : String(err),
              }),
            );
        } catch (err) {
          void bridge
            .replyScreenBotTranscription?.({
              shotId: payload.shotId,
              requestId: payload.requestId,
              accountEpoch: payload.accountEpoch,
              ok: false,
              error: err instanceof Error ? err.message : String(err),
            })
            .catch(() => {});
        }
      },
      onDeliver: (payload) => {
        const channelId = resolveDirectChannelForBot(payload.botId);
        const curDurable = latestRef.current.durableSend;
        if (!channelId || !curDurable) {
          void bridge
            .replyScreenBotDelivery?.({
              shotId: payload.shotId,
              accountEpoch: payload.accountEpoch,
              ok: false,
              error: "No direct channel matched target Bot",
            })
            .catch(() => {});
          return;
        }
        void curDurable
          .enqueueStaged({
            channelId,
            content: payload.content,
            nonce: payload.nonce,
            stagedAttachments: [
              {
                stagingId: payload.stagingId,
                name: payload.fileName,
                mimeType: payload.mimeType,
                byteSize: payload.byteSize,
              },
            ],
          })
          .then(() =>
            bridge.replyScreenBotDelivery?.({
              shotId: payload.shotId,
              accountEpoch: payload.accountEpoch,
              ok: true,
            }),
          )
          .catch((err) =>
            bridge.replyScreenBotDelivery?.({
              shotId: payload.shotId,
              accountEpoch: payload.accountEpoch,
              ok: false,
              error: err instanceof Error ? err.message : String(err),
            }),
          );
      },
    });

    const unsubBotDock = bridge.subscribeBotDockEvents?.({
      onNavigate: (nav) => {
        if (nav.botId) latestRef.current.selectBot(nav.botId);
        latestRef.current.setActiveSection(nav.section === "outcomes" ? "outcomes" : "chat");
      },
      onDeliver: (payload) => {
        const { api: curApi, session: curSession, snapshot: curSnap, durableSend: curDurable } =
          latestRef.current;
        const fail = (message: string) => {
          void bridge
            .replyBotDockDelivery?.({
              deliveryId: payload.deliveryId,
              accountEpoch: payload.accountEpoch,
              ok: false,
              error: message,
            })
            .catch(() => {});
        };

        if (payload.mode === "outcome" && curApi) {
          const scope = curSession?.authScope ?? "default";
          const botName = curSnap?.bots.find((b) => b.id === payload.botId)?.name ?? payload.botId;
          const runOutcome = async () => {
            const uploaded: Array<{
              sha256: string;
              fileName: string;
              mimeType: string;
              byteSize: number;
            }> = [];
            try {
              for (const att of payload.stagedAttachments) {
                const rawBytes = await bridge.durableSendReadStaged(scope, att.stagingId);
                const meta = await curApi.uploadAsset(att.fileName, att.mimeType, rawBytes);
                uploaded.push({
                  sha256: meta.sha256,
                  fileName: att.fileName,
                  mimeType: att.mimeType,
                  byteSize: att.byteSize,
                });
              }
              await curApi.createOutcomeIntake(
                payload.content || "BotDock Outcome",
                botName,
                uploaded,
                { botId: payload.botId, clientRequestId: payload.nonce },
              );
              for (const att of payload.stagedAttachments) {
                await bridge.durableSendDiscardStaged(scope, att.stagingId).catch(() => {});
              }
              await bridge.replyBotDockDelivery?.({
                deliveryId: payload.deliveryId,
                accountEpoch: payload.accountEpoch,
                ok: true,
              });
            } catch (err) {
              fail(err instanceof Error ? err.message : String(err));
            }
          };
          void runOutcome();
          return;
        }

        const channelId = resolveDirectChannelForBot(payload.botId);
        if (!channelId || !curDurable) {
          fail("No direct channel matched target Bot");
          return;
        }
        void curDurable
          .enqueueStaged({
            channelId,
            content: payload.content,
            nonce: payload.nonce,
            stagedAttachments: payload.stagedAttachments.map((a) => ({
              stagingId: a.stagingId,
              name: a.fileName,
              mimeType: a.mimeType,
              byteSize: a.byteSize,
            })),
          })
          .then(() =>
            bridge.replyBotDockDelivery?.({
              deliveryId: payload.deliveryId,
              accountEpoch: payload.accountEpoch,
              ok: true,
            }),
          )
          .catch((err) => fail(err instanceof Error ? err.message : String(err)));
      },
    });

    return () => {
      unsubScreenBot?.();
      unsubBotDock?.();
    };
  }, [bridge, isHostedWeb]);

  return null;
}

export function WorkspaceShell({
  locale,
  appearance,
  accent,
  glassDisabled,
  glassBackend,
  desktopHost,
  onChangeLocale,
  onChangeAppearance,
  onChangeAccent,
  onToggleGlassDisabled,
}: WorkspaceShellProps) {
  const {
    api, bridge, session, enterprisePaused, setEnterprisePaused, signOut, switchServer, isHostedWeb,
    enterDemoMode, busy,
  } = useAuth();
  const {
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
    channelEventSeq,
    setActiveSection,
    selectBot,
    selectChannel,
    setInspectorOpen,
    setSearchOpen,
    runSearch,
    refreshSnapshot,
    nudgeReconnect,
  } = useWorkspace();

  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
      return window.matchMedia("(max-width: 767px)").matches;
    }
    return false;
  });
  const [searchQuery, setSearchQuery] = useState("");
  const [inspectorTab, setInspectorTab] = useState<"activity" | "vnc" | "voice">("activity");
  const [shortcuts, setShortcuts] = useState<KeyboardShortcutsView>({
    bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
    screenbotShortcut: "DoubleCommand",
    recording: false,
  });
  const [shortcutRecording, setShortcutRecording] = useState(false);
  const [stopBranchSignal, setStopBranchSignal] = useState(0);
  const [previewDoc, setPreviewDoc] = useState<PreviewDocumentTarget | null>(null);
  const [queuedPrompt, setQueuedPrompt] = useState<{ id: number; text: string } | null>(null);
  const [deepLinkSettingsTab, setDeepLinkSettingsTab] = useState<SettingsTabId | null>(null);
  const [deepLinkSettingsPanel, setDeepLinkSettingsPanel] = useState<string | null>(null);
  const [trayNoticeOpen, setTrayNoticeOpen] = useState(false);

  const t = (key: AppMessageKey) => translate(locale, key);

  const isEnterprise =
    session?.spaceKind === "enterprise" ||
    snapshot?.spaceContext.spaceType === "enterprise" ||
    Boolean(snapshot?.capabilities.modelSettingsHidden);

  const selectedBot =
    snapshot?.bots.find((b) => b.id === selectedBotId) ?? snapshot?.bots[0] ?? null;
  const selectedChannel =
    snapshot?.channels.find((c) => c.id === selectedChannelId) ?? snapshot?.channels[0] ?? null;

  const totalUnreadChat = Object.values(unreadByChannel).reduce((sum, n) => sum + n, 0);

  // Load persisted shortcuts from HostBridge on mount
  useEffect(() => {
    if (isHostedWeb) return;
    let cancelled = false;
    void bridge
      .getShortcuts()
      .then((loaded) => {
        if (!cancelled) setShortcuts(loaded);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [bridge, isHostedWeb]);

  // Subscribe to desktop deep links (`botseat://app/v1/...`) — also drain cold-start pending deep link
  useEffect(() => {
    if (isHostedWeb) return;
    const handleRoute = (route: {
      route: string;
      section?: string;
      panel?: string | null;
      channelId?: string | null;
    }) => {
      if (route.route === "settings") {
        const sec = route.section ?? "general";
        if (sec === "local-services" || sec === "remote-access" || sec === "server") {
          setDeepLinkSettingsTab("server");
        } else if (sec === "updates") {
          setDeepLinkSettingsTab("updates");
        } else if (sec === "shortcuts") {
          setDeepLinkSettingsTab("keyboard");
        } else if (sec === "notifications") {
          setDeepLinkSettingsTab("notifications");
        } else {
          setDeepLinkSettingsTab("general");
        }
        setDeepLinkSettingsPanel(route.panel ?? null);
        setActiveSection("settings");
      } else if (route.route === "chat") {
        if (route.channelId) selectChannel(route.channelId);
        setActiveSection("chat");
      } else if (route.route === "outcomes") {
        setActiveSection("outcomes");
      }
    };

    void bridge
      .takePendingDeepLink?.()
      .then((pending) => {
        if (pending) handleRoute(pending);
      })
      .catch(() => {});

    const unsubDeepLink = bridge.subscribeDeepLink?.(handleRoute);
    const unsubTrayNotice = bridge.subscribeTrayFirstHide?.(() => {
      setTrayNoticeOpen(true);
    });
    return () => {
      unsubDeepLink?.();
      unsubTrayNotice?.();
    };
  }, [bridge, isHostedWeb, selectChannel, setActiveSection]);

  // Dynamic in-app shortcuts bound to persisted `shortcuts.bindings`; suspended while recording
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (shortcutRecording || shortcuts.recording) return;

      const b = shortcuts.bindings;
      if (matchesShortcutBinding(event, b.globalSearch)) {
        event.preventDefault();
        setSearchOpen(true);
      } else if (matchesShortcutBinding(event, b.toggleSidebar)) {
        event.preventDefault();
        setSidebarCollapsed((prev) => !prev);
      } else if (matchesShortcutBinding(event, b.openSettings)) {
        event.preventDefault();
        setActiveSection("settings");
      } else if (matchesShortcutBinding(event, b.toggleInspector)) {
        event.preventDefault();
        setInspectorOpen(!inspectorOpen);
      } else if (matchesShortcutBinding(event, b.newChat)) {
        event.preventDefault();
        setActiveSection("chat");
      } else if (matchesShortcutBinding(event, b.stopActiveBranch)) {
        event.preventDefault();
        setStopBranchSignal((n) => n + 1);
      } else if (matchesShortcutBinding(event, b.dictation)) {
        event.preventDefault();
        setInspectorTab("voice");
        setInspectorOpen(true);
      } else if (
        matchesShortcutBinding(event, b.prevBot) ||
        matchesShortcutBinding(event, b.nextBot)
      ) {
        const botsList = snapshot?.bots ?? [];
        if (botsList.length === 0) return;
        event.preventDefault();
        const curIdx = botsList.findIndex((item) => item.id === selectedBot?.id);
        const delta = matchesShortcutBinding(event, b.prevBot) ? -1 : 1;
        const nextIdx = (curIdx < 0 ? 0 : curIdx + delta + botsList.length) % botsList.length;
        selectBot(botsList[nextIdx].id);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    shortcuts,
    shortcutRecording,
    inspectorOpen,
    snapshot?.bots,
    selectedBot?.id,
    selectBot,
    setActiveSection,
    setInspectorOpen,
    setSearchOpen,
  ]);

  // Native desktop / Web notification click -> jump directly to target channel
  useEffect(() => {
    return bridge.subscribeNotificationClick((payload) => {
      if (payload.channelId) {
        selectChannel(payload.channelId);
        setActiveSection("chat");
      }
    });
  }, [bridge, selectChannel, setActiveSection]);

  const handleSearchSubmit = (e: FormEvent) => {
    e.preventDefault();
    void runSearch(searchQuery);
  };

  const navItems: Array<{
    id: WorkspaceNavSection;
    label: string;
    icon: typeof MessageSquare;
    badgeCount?: number;
    badgeTone?: "danger" | "warning";
  }> = [
    {
      id: "chat",
      label: t("navChat"),
      icon: MessageSquare,
      badgeCount: totalUnreadChat || undefined,
      badgeTone: "danger",
    },
    { id: "outcomes", label: t("navOutcomes"), icon: Target },
    {
      id: "inbox",
      label: t("navInbox"),
      icon: Inbox,
      badgeCount: activity?.needsMeCount || undefined,
      badgeTone: "warning",
    },
    { id: "routines", label: t("navRoutines"), icon: CalendarClock },
    { id: "library", label: t("navLibrary"), icon: FolderOpen },
    { id: "plugins", label: t("navPlugins"), icon: Blocks },
  ];

  const streamTone =
    enterprisePaused || transport === "disconnected"
      ? "danger"
      : transport === "poll"
        ? "warning"
        : "success";

  const searchShortcutHint = formatBindingForDisplay(shortcuts.bindings.globalSearch);

  const inspectorBody = (
    <>
      <div className="h-12 px-3 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2">
        <SegmentedControl<"activity" | "vnc" | "voice">
          ariaLabel={t("activityPanelTitle")}
          size="xs"
          value={inspectorTab}
          onChange={setInspectorTab}
          options={[
            {
              value: "activity",
              label: t("activityPanelTitle"),
              icon: <Activity strokeWidth={1.75} />,
            },
            { value: "vnc", label: t("navVnc"), icon: <Monitor strokeWidth={1.75} /> },
            { value: "voice", label: t("navLiveVoice"), icon: <AudioLines strokeWidth={1.75} /> },
          ]}
        />
        <IconButton
          label={t("close")}
          size="sm"
          className="lg:hidden"
          onClick={() => setInspectorOpen(false)}
        >
          <X strokeWidth={1.75} />
        </IconButton>
      </div>

      <div className="flex-1 overflow-y-auto p-3.5 space-y-3">
        {inspectorTab === "vnc" ? (
          selectedBot ? (
            <VncTakeoverView
              api={api}
              botId={selectedBot.id}
              botName={selectedBot.name}
              locale={locale}
              enterprisePaused={enterprisePaused}
              compact
            />
          ) : (
            <div className="p-4 text-center text-caption text-[var(--text-tertiary)]">
              {t("emptyBots")}
            </div>
          )
        ) : inspectorTab === "voice" ? (
          selectedChannel ? (
            <LiveVoicePanel
              api={api}
              channelId={selectedChannel.id}
              locale={locale}
              enterprisePaused={enterprisePaused}
              compact
            />
          ) : (
            <div className="p-4 text-center text-caption text-[var(--text-tertiary)]">
              {t("emptyBots")}
            </div>
          )
        ) : (
          <>
            <div className="flex items-center gap-1.5">
              <Badge tone="success" size="sm">
                {t("runningTasksLabel")} {activity?.runningCount ?? snapshot?.activeRuns.length ?? 0}
              </Badge>
              <Badge tone="warning" size="sm">
                {t("needsMeLabel")} {activity?.needsMeCount ?? 0}
              </Badge>
            </div>

            {activity && activity.items.length > 0 ? (
              <div className="space-y-2">
                {activity.items.map((item) => (
                  <div
                    key={item.id}
                    className="p-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-caption font-medium text-[var(--text-primary)] truncate">
                        {item.botName || t("appName")}
                      </span>
                      <Badge
                        tone={item.status === "needs_approval" ? "warning" : "info"}
                        size="sm"
                        dot
                      >
                        {item.status}
                      </Badge>
                    </div>
                    <p className="text-body-sm text-[var(--text-secondary)]">{item.title}</p>
                  </div>
                ))}
              </div>
            ) : (
              <div className="p-4 text-center text-caption text-[var(--text-tertiary)]">
                {t("noActiveTasks")}
              </div>
            )}

            {recentEvents.length > 0 && (
              <div className="pt-2 border-t border-[var(--border-hairline)] space-y-1.5">
                <div className="text-micro text-[var(--text-tertiary)] uppercase">
                  {t("syncStreamLabel")}
                </div>
                {recentEvents.slice(0, 6).map((ev) => (
                  <div
                    key={`${ev.sequence}-${ev.topic}`}
                    className="text-caption font-mono text-[var(--text-secondary)] truncate tabular-nums"
                  >
                    #{ev.sequence} {ev.topic}
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    </>
  );

  return (
    <DurableSendProvider scope={session?.authScope ?? "default"} api={api} bridge={bridge}>
    <DesktopOverlayBridge locale={locale} appearance={appearance} />
    <div
      data-testid="workspace-viewport"
      className="bs-app-viewport w-full flex overflow-hidden relative"
      style={{
        gap: "var(--frame-gap)",
        background:
          desktopHost && !glassDisabled
            ? "var(--bg-glass-sidebar-native)"
            : glassDisabled
              ? "var(--bg-window)"
              : "var(--wallpaper)",
      }}
    >
      {/* Mobile backdrop for slide-over sidebar drawer (< 768px) */}
      {!sidebarCollapsed && (
        <button
          type="button"
          data-testid="mobile-sidebar-backdrop"
          aria-label={t("mobileDrawerClose")}
          onClick={() => setSidebarCollapsed(true)}
          className="md:hidden fixed inset-0 z-[var(--z-backdrop)] bg-[var(--bg-scrim)] backdrop-blur-[2px] border-0 p-0 cursor-default"
        />
      )}

      {/* Left Liquid Glass Sidebar (docked on >= 768px, slide-over drawer on < 768px) */}
      {!sidebarCollapsed && (
        <aside
          data-testid="workspace-sidebar"
          className="fixed md:static inset-y-0 left-0 z-[var(--z-drawer)] md:z-auto w-[264px] md:w-[252px] shrink-0 flex flex-col justify-between px-2.5 bs-mobile-safe-top pb-[max(10px,env(safe-area-inset-bottom))] select-none overflow-hidden bg-[var(--bg-window)] md:bg-transparent shadow-2xl md:shadow-none"
        >
          <div className="flex flex-col min-h-0 flex-1">
            {/* macOS traffic-lights safe zone + drag region */}
            <div
              data-tauri-drag-region={desktopHost ? "" : undefined}
              className={`flex items-center justify-between px-1 ${desktopHost ? "h-10 pt-2" : "h-10"}`}
            >
              <div className={`flex items-center gap-1.5 ${desktopHost ? "pl-[68px]" : ""}`}>
                {session?.mode === "demo" && (
                  <Badge tone="info" size="sm">
                    {t("demoBadge")}
                  </Badge>
                )}
              </div>
              <Tooltip content={t("collapseSidebar")}>
                <IconButton
                  label={t("collapseSidebar")}
                  size="sm"
                  onClick={() => setSidebarCollapsed(true)}
                >
                  <PanelLeft strokeWidth={1.75} />
                </IconButton>
              </Tooltip>
            </div>

            {/* Search button triggering global search modal */}
            <button
              type="button"
              onClick={() => {
                setSearchOpen(true);
                if (typeof window !== "undefined" && window.matchMedia?.("(max-width: 767px)")?.matches) {
                  setSidebarCollapsed(true);
                }
              }}
              className="mt-1.5 w-full text-left cursor-pointer bs-touch-target"
            >
              <SearchInput
                readOnly
                placeholder={t("searchPlaceholder")}
                shortcutHint={searchShortcutHint}
                className="pointer-events-none"
              />
            </button>

            {/* Primary workspace nav */}
            <nav className="mt-3 space-y-0.5 text-body-sm" aria-label={t("appName")}>
              {navItems.map((item) => {
                const Icon = item.icon;
                const active = activeSection === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => {
                      setActiveSection(item.id);
                      if (typeof window !== "undefined" && window.matchMedia?.("(max-width: 767px)")?.matches) {
                        setSidebarCollapsed(true);
                      }
                    }}
                    className={`w-full h-8 px-2.5 rounded-[var(--radius-sm)] flex items-center justify-between gap-2 transition-colors cursor-pointer bs-touch-target ${
                      active
                        ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)] font-medium"
                        : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    <span className="flex items-center gap-2 min-w-0">
                      <Icon className="w-4 h-4 shrink-0" strokeWidth={1.75} />
                      <span className="truncate">{item.label}</span>
                    </span>
                    {item.badgeCount ? (
                      <CountBadge count={item.badgeCount} tone={item.badgeTone ?? "warning"} size="sm" />
                    ) : null}
                  </button>
                );
              })}
            </nav>

            {/* Bots & Channels list */}
            <div className="mt-4 flex-1 min-h-0 overflow-y-auto space-y-3 pr-0.5">
              <div>
                <div className="px-2.5 pb-1 text-micro text-[var(--text-tertiary)] uppercase">
                  {t("myBotsHeading")}
                </div>
                {snapshot && snapshot.bots.length > 0 ? (
                  <div className="space-y-0.5">
                    {snapshot.bots.map((bot, idx) => {
                      const active = activeSection === "chat" && selectedBot?.id === bot.id;
                      const initial = bot.name.trim().slice(0, 1).toUpperCase() || "B";
                      const isRunning = bot.status === "running";
                      return (
                        <button
                          key={bot.id}
                          type="button"
                          onClick={() => {
                            selectBot(bot.id);
                            if (typeof window !== "undefined" && window.matchMedia?.("(max-width: 767px)")?.matches) {
                              setSidebarCollapsed(true);
                            }
                          }}
                          className={`w-full px-2 py-1.5 rounded-[var(--radius-sm)] flex items-center gap-2.5 text-left transition-colors cursor-pointer bs-touch-target ${
                            active
                              ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)]"
                              : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                          }`}
                        >
                          <BotAvatar icon={bot.icon} color={bot.color} size={28}>
                            <span
                              className="w-7 h-7 rounded-full shrink-0 inline-flex items-center justify-center text-[12px] font-semibold"
                              style={{
                                background: AVATAR_TONES[idx % AVATAR_TONES.length],
                                color: "var(--avatar-fg)",
                                boxShadow: "var(--avatar-rim)",
                              }}
                            >
                              {initial}
                            </span>
                          </BotAvatar>
                          <div className="min-w-0 flex-1">
                            <div className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                              {bot.name}
                            </div>
                            <div className="text-micro text-[var(--text-tertiary)] truncate">
                              {bot.title || bot.description || bot.status}
                            </div>
                          </div>
                          {isRunning && <StatusDot tone="success" pulse />}
                        </button>
                      );
                    })}
                  </div>
                ) : (
                  <div className="px-2.5 py-2 text-caption text-[var(--text-tertiary)]">
                    {loading ? t("loading") : t("emptyBots")}
                  </div>
                )}
              </div>

              {snapshot && snapshot.channels.length > 0 && (
                <div>
                  <div className="px-2.5 pb-1 text-micro text-[var(--text-tertiary)] uppercase">
                    {t("channelsHeading")}
                  </div>
                  <div className="space-y-0.5">
                    {snapshot.channels
                      .filter((c) => !c.hiddenFromSidebar)
                      .map((chan) => {
                        const active = activeSection === "chat" && selectedChannel?.id === chan.id;
                        const unread = unreadByChannel[chan.id] ?? 0;
                        return (
                          <button
                            key={chan.id}
                            type="button"
                            onClick={() => {
                              selectChannel(chan.id);
                              if (typeof window !== "undefined" && window.matchMedia?.("(max-width: 767px)")?.matches) {
                                setSidebarCollapsed(true);
                              }
                            }}
                            className={`w-full h-7 px-2.5 rounded-[var(--radius-sm)] flex items-center justify-between gap-2 text-body-sm cursor-pointer bs-touch-target ${
                              active
                                ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)] font-medium"
                                : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)]"
                            }`}
                          >
                            <span className="truncate">{chan.name || chan.id}</span>
                            <span className="flex items-center gap-1 shrink-0">
                              {unread > 0 && <CountBadge count={unread} tone="danger" size="sm" />}
                              {chan.kind === "group" && (
                                <Badge tone="neutral" size="sm">
                                  {t("groupTag")}
                                </Badge>
                              )}
                            </span>
                          </button>
                        );
                      })}
                  </div>
                </div>
              )}
            </div>
          </div>

          {/* Bottom Space Capsule & Settings Menu */}
          <div className="pt-2 border-t border-[var(--border-hairline)] flex items-center justify-between gap-2">
            <button
              type="button"
              onClick={() => {
                setActiveSection("settings");
                if (typeof window !== "undefined" && window.matchMedia?.("(max-width: 767px)")?.matches) {
                  setSidebarCollapsed(true);
                }
              }}
              className="flex-1 min-w-0 px-2.5 py-1.5 rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] hover:bg-[var(--bg-surface-hover)] border border-[var(--border-hairline)] flex items-center gap-2 text-left cursor-pointer transition-colors bs-touch-target"
            >
              <StatusDot tone={enterprisePaused ? "danger" : "success"} pulse={!enterprisePaused} />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                    {isEnterprise
                      ? snapshot?.spaceContext.enterpriseName ||
                        session?.enterpriseName ||
                        t("enterpriseSpace")
                      : session?.user?.displayName || session?.user?.username || t("personalSpace")}
                  </span>
                  {isEnterprise && (
                    <Badge tone="enterprise" size="sm">
                      Enterprise
                    </Badge>
                  )}
                </div>
                <div className="text-micro text-[var(--text-tertiary)] truncate tabular-nums">
                  {enterprisePaused
                    ? t("disconnected")
                    : `${t("cursorLabel")} #${cursor}`}
                </div>
              </div>
            </button>

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <IconButton label={t("navSettings")} size="md">
                  <SlidersHorizontal strokeWidth={1.75} />
                </IconButton>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" side="top">
                <DropdownMenuLabel>{t("navSettings")}</DropdownMenuLabel>
                <DropdownMenuItem
                  icon={<Settings strokeWidth={1.75} />}
                  onSelect={() => setActiveSection("settings")}
                >
                  {t("navSettings")}
                </DropdownMenuItem>
                <DropdownMenuItem
                  icon={<RefreshCw strokeWidth={1.75} />}
                  onSelect={() => void refreshSnapshot()}
                >
                  {t("refreshSnapshot")}
                </DropdownMenuItem>
                {isEnterprise && session?.mode === "demo" && (
                  <DropdownMenuItem
                    icon={enterprisePaused ? <Wifi strokeWidth={1.75} /> : <WifiOff strokeWidth={1.75} />}
                    onSelect={() => setEnterprisePaused(!enterprisePaused)}
                  >
                    {enterprisePaused
                      ? t("enterpriseRestoreConnect")
                      : t("enterpriseSimulateDisconnect")}
                  </DropdownMenuItem>
                )}
                {session?.mode === "demo" && (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuLabel>{t("switchSpace")}</DropdownMenuLabel>
                    {(["personal", "enterprise"] as const).map((space) => {
                      const current = session.spaceKind === space;
                      const Icon = space === "personal" ? UserRound : Building2;
                      return (
                        <DropdownMenuItem
                          key={space}
                          icon={<Icon strokeWidth={1.75} />}
                          aria-current={current || undefined}
                          disabled={busy}
                          onSelect={() => {
                            if (!current) void enterDemoMode(space);
                          }}
                        >
                          <span className="flex items-center justify-between gap-2">
                            {t(space === "personal" ? "personalSpace" : "enterpriseSpace")}
                            {current && <Check size={15} strokeWidth={2} aria-hidden="true" />}
                          </span>
                        </DropdownMenuItem>
                      );
                    })}
                  </>
                )}
                {!isHostedWeb && session?.mode === "live" && (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem
                      icon={<RefreshCw strokeWidth={1.75} />}
                      onSelect={() => switchServer()}
                    >
                      {t("switchServer")}
                    </DropdownMenuItem>
                  </>
                )}
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  danger
                  icon={<LogOut strokeWidth={1.75} />}
                  onSelect={() => void signOut()}
                >
                  {t("signOut")}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </aside>
      )}

      {/* Main Floating Rounded Canvas Card */}
      <section className="flex-1 min-w-0 bs-canvas-card flex flex-col">
        {/* Top bar */}
        <header
          data-tauri-drag-region={desktopHost ? "" : undefined}
          className="h-12 shrink-0 px-2 sm:px-4 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2 sm:gap-3 overflow-hidden"
        >
          <div className="flex items-center gap-2 min-w-0 flex-1">
            {sidebarCollapsed && (
              <IconButton
                label={t("expandSidebar")}
                size="sm"
                className="shrink-0"
                onClick={() => setSidebarCollapsed(false)}
              >
                <PanelLeft strokeWidth={1.75} />
              </IconButton>
            )}
            <div className="min-w-0 flex-1">
              <div className="text-h3 text-[var(--text-primary)] truncate">
                {activeSection === "chat"
                  ? selectedBot?.name || selectedChannel?.name || t("navChat")
                  : activeSection === "settings"
                    ? t("navSettings")
                    : navItems.find((n) => n.id === activeSection)?.label || t("appName")}
              </div>
              <div className="text-micro text-[var(--text-tertiary)] truncate">
                {session?.serverUrl || t("chatHeaderSub")}
              </div>
            </div>
          </div>

          <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
            <Badge
              tone={streamTone}
              dot
              pulse={transport === "sse" && !enterprisePaused}
              className="hidden md:inline-flex"
            >
              {t("syncStreamLabel")}: {enterprisePaused ? t("disconnected") : transport.toUpperCase()} · #{cursor}
            </Badge>
            <Button
              variant="secondary"
              size="xs"
              className="hidden sm:inline-flex"
              leftIcon={<Monitor strokeWidth={1.75} />}
              onClick={() => {
                setInspectorTab("vnc");
                setInspectorOpen(true);
              }}
            >
              {t("navVnc")}
            </Button>
            <Button
              variant="secondary"
              size="xs"
              className="hidden sm:inline-flex"
              leftIcon={<AudioLines strokeWidth={1.75} />}
              onClick={() => {
                setInspectorTab("voice");
                setInspectorOpen(true);
              }}
            >
              {t("navLiveVoice")}
            </Button>
            <IconButton label={t("searchPlaceholder")} size="sm" onClick={() => setSearchOpen(true)}>
              <Search strokeWidth={1.75} />
            </IconButton>
            <IconButton
              label={t("activityPanelTitle")}
              size="sm"
              onClick={() => setInspectorOpen(!inspectorOpen)}
            >
              <PanelRight strokeWidth={1.75} />
            </IconButton>
          </div>
        </header>

        {/* Workspace-level Status Banners (Outage / Disconnect / Tray Notice) */}
        {((isEnterprise && enterprisePaused) ||
          (!isEnterprise && session?.mode === "live" && transport === "disconnected" && loadError) ||
          trayNoticeOpen) && (
          <div
            data-testid="workspace-banner-slot"
            data-chat-floating={activeSection === "chat" ? "true" : "false"}
            data-desktop-host={desktopHost ? "true" : undefined}
            data-sidebar-collapsed={sidebarCollapsed ? "true" : "false"}
            className="bs-workspace-banner-slot shrink-0 flex flex-col gap-2"
          >
            {/* Enterprise Fail-Closed Outage Banner */}
            {isEnterprise && enterprisePaused && (
              <Banner
                tone="danger"
                variant="capsule"
                title={t("enterprisePausedDesc")}
                heading={t("enterprisePausedTitle")}
                icon={<AlertTriangle strokeWidth={1.75} />}
                action={
                  <Button
                    variant="secondary"
                    size="xs"
                    pill
                    onClick={() => {
                      if (session?.mode === "demo") {
                        setEnterprisePaused(false);
                      } else {
                        nudgeReconnect();
                      }
                    }}
                  >
                    {t("enterpriseRetryBtn")}
                  </Button>
                }
              >
                {t("enterprisePausedBannerDesc")}
              </Banner>
            )}

            {/* Personal Space Live Disconnect / Auto-Reconnect Banner */}
            {!isEnterprise && session?.mode === "live" && transport === "disconnected" && loadError && (
              <Banner
                tone="warning"
                variant="capsule"
                heading={t("connectionLostBannerTitle")}
                icon={<WifiOff strokeWidth={1.75} />}
                action={
                  <Button
                    variant="secondary"
                    size="xs"
                    pill
                    onClick={() => nudgeReconnect()}
                  >
                    {t("retry")}
                  </Button>
                }
              >
                {t("connectionLostBannerDesc")}
              </Banner>
            )}

            {/* First-time Close-to-Tray Background Notice */}
            {trayNoticeOpen && (
              <Banner
                tone="info"
                variant="capsule"
                action={
                  <Button variant="ghost" size="xs" pill onClick={() => setTrayNoticeOpen(false)}>
                    {t("close")}
                  </Button>
                }
              >
                {t("trayFirstHideNotice")}
              </Banner>
            )}
          </div>
        )}

        {/* Section Body */}
        {activeSection === "settings" ? (
          <SettingsView
            api={api}
            bridge={bridge}
            locale={locale}
            appearance={appearance}
            accent={accent}
            glassDisabled={glassDisabled}
            glassBackend={glassBackend}
            isEnterprise={isEnterprise}
            isHostedWeb={isHostedWeb}
            enterprisePaused={enterprisePaused}
            serverUrl={session?.serverUrl ?? ""}
            enterpriseName={snapshot?.spaceContext.enterpriseName || session?.enterpriseName}
            policyState={snapshot?.spaceContext.policyState}
            initialTab={deepLinkSettingsTab}
            initialPanel={deepLinkSettingsPanel}
            onChangeLocale={onChangeLocale}
            onChangeAppearance={onChangeAppearance}
            onChangeAccent={onChangeAccent}
            onToggleGlassDisabled={onToggleGlassDisabled}
            onShortcutsChanged={setShortcuts}
            onRecordingChange={setShortcutRecording}
          />
        ) : activeSection === "chat" ? (
          <ChatView
            api={api}
            bridge={bridge}
            authScope={session?.authScope ?? "default"}
            channelId={selectedChannel?.id ?? null}
            channelTitle={selectedChannel?.name || selectedBot?.name || t("navChat")}
            bots={snapshot?.bots ?? []}
            locale={locale}
            enterprisePaused={enterprisePaused}
            isEnterprise={isEnterprise}
            refreshSeq={(selectedChannel ? (channelEventSeq[selectedChannel.id] ?? 0) : 0) + reconnectSeq}
            stopBranchSignal={stopBranchSignal}
            queuedPrompt={queuedPrompt}
            onPreviewAttachment={setPreviewDoc}
            renderRichContent={(content, compact) => (
              <RichMarkdown
                content={content}
                locale={locale}
                appearance={appearance}
                compact={compact}
              />
            )}
          />
        ) : activeSection === "outcomes" ? (
          <OutcomesView api={api} locale={locale} enterprisePaused={enterprisePaused} />
        ) : activeSection === "inbox" ? (
          <DecisionInboxView api={api} locale={locale} enterprisePaused={enterprisePaused} />
        ) : activeSection === "routines" ? (
          <RoutinesView api={api} locale={locale} enterprisePaused={enterprisePaused} />
        ) : activeSection === "library" ? (
          <LibraryView
            api={api}
            locale={locale}
            enterprisePaused={enterprisePaused}
            onPreviewDocument={setPreviewDoc}
          />
        ) : (
          <PluginsView
            api={api}
            bridge={bridge}
            authScope={session?.authScope ?? "personal"}
            locale={locale}
            isEnterprise={isEnterprise}
            enterprisePaused={enterprisePaused}
          />
        )}
      </section>

      {/* Right-side Inspector: docked on >=1024px, floating overlay drawer on narrow/mobile viewports */}
      {inspectorOpen && (
        <>
          <aside className="hidden lg:flex w-[360px] shrink-0 bs-canvas-card flex-col">
            {inspectorBody}
          </aside>
          <aside
            data-testid="inspector-mobile-drawer"
            className="lg:hidden fixed inset-y-2 right-2 z-[var(--z-drawer)] w-[min(360px,calc(100vw-16px))] bs-canvas-card flex flex-col shadow-xl"
          >
            {inspectorBody}
          </aside>
        </>
      )}

      {/* Full-Format Lazy-Loaded Document & Media Preview Modal */}
      <AttachmentPreviewModal
        doc={previewDoc}
        open={Boolean(previewDoc)}
        onOpenChange={(open) => {
          if (!open) setPreviewDoc(null);
        }}
        locale={locale}
        appearance={appearance}
        api={api}
        onFollowUp={(doc, question) => {
          setActiveSection("chat");
          setQueuedPrompt({ id: Date.now(), text: `[${doc.name}] ${question}` });
        }}
      />

      {/* Global Search Modal */}
      <Modal
        open={searchOpen}
        onOpenChange={setSearchOpen}
        title={t("searchPlaceholder")}
        maxWidthClass="max-w-[540px]"
      >
        <form onSubmit={handleSearchSubmit} className="space-y-3">
          <SearchInput
            value={searchQuery}
            onChange={(e) => {
              const val = e.target.value;
              setSearchQuery(val);
              void runSearch(val);
            }}
            placeholder={t("searchEmptyPrompt")}
            autoFocus
            shortcutHint="↵"
          />
          <div className="max-h-[300px] overflow-y-auto space-y-1.5">
            {searching ? (
              <div className="py-6 text-center text-caption text-[var(--text-tertiary)]">
                {t("loading")}
              </div>
            ) : searchHits.length > 0 ? (
              searchHits.map((hit) => (
                <button
                  key={hit.id}
                  type="button"
                  onClick={() => {
                    if (hit.botId) selectBot(hit.botId);
                    else if (hit.channelId) selectChannel(hit.channelId);
                    setSearchOpen(false);
                  }}
                  className="w-full text-left p-2.5 rounded-[var(--radius-md)] hover:bg-[var(--bg-surface-hover)] border border-[var(--border-hairline)] cursor-pointer transition-colors"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                      {hit.title}
                    </span>
                    <Badge tone="neutral" size="sm">
                      {hit.kind}
                    </Badge>
                  </div>
                  <p className="mt-0.5 text-caption text-[var(--text-secondary)] truncate">
                    {hit.snippet}
                  </p>
                </button>
              ))
            ) : (
              <div className="py-6 text-center text-caption text-[var(--text-tertiary)]">
                {searchQuery.trim() ? t("searchNoHits") : t("searchEmptyPrompt")}
              </div>
            )}
          </div>
        </form>
      </Modal>
    </div>
    </DurableSendProvider>
  );
}
