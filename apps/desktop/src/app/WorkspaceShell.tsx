import { DocumentJobProvider } from "../features/chat/DesktopJobCard";
import { BotAvatar, PrimaryBotCrownBadge } from "../components/brand/BotAvatar";
import { UserAvatar } from "../components/brand/UserAvatar";
import { robotLook } from "../components/brand/robotLooks";
import {
  Suspense,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FormEvent,
  type MouseEvent,
  type RefObject,
} from "react";
import calendarLogo from "../assets/apps/google-calendar.svg?url";
import notionLogo from "../assets/apps/notion.svg?url";
import slackLogo from "../assets/apps/slack.svg?url";
import {
  AlertTriangle,
  BellOff,
  Building2,
  Check,
  ChevronDown,
  ChevronRight,
  Eraser,
  FolderInput,
  FolderKanban,
  FolderMinus,
  FolderPlus,
  LogOut,
  MoreHorizontal,
  PanelLeft,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Search,
  Server,
  Settings,
  Target,
  Trash2,
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  MessageSquare,
  UserRound,
  Users,
  Wifi,
  WifiOff,
  X,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  ChunkErrorBoundary,
  CountBadge,
  lazyWithRetry,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  Input,
  Modal,
  SearchInput,
  StatusDot,
  Tooltip,
  TooltipProvider,
} from "../components/ui";
import { translate, type AppMessageKey } from "../i18n";
import { ChatView } from "../features/chat/ChatView";
import type { DeepLinkRouteEvent, SavedSpace } from "../lib/host-bridge";
import { useAccountMenuUpdate } from "../features/updates/desktopUpdate";
import {
  DesktopUpdateBadge,
  DesktopUpdateCard,
  DesktopUpdateDialog,
} from "../features/updates/DesktopUpdateNotice";
import { readPersonalSpaceName, usePersonalSpaceName } from "../lib/space-names";
import { cn } from "../lib/cn";
import { BrandingWatermark } from "../components/brand/BrandingWatermark";
import { QuickCapture } from "../features/outcomes/QuickCapture";
import { useGoalBadge } from "../features/outcomes/useGoalBadge";
import { RichMarkdown } from "../features/preview/RichMarkdown";

const LazyPresentationView = lazyWithRetry(() =>
  import("../features/rich/PresentationView").then((m) => ({ default: m.PresentationView })),
);
const LazyOutcomesView = lazyWithRetry(() =>
  import("../features/outcomes/OutcomesView").then((m) => ({ default: m.OutcomesView })),
);
const LazyRoutinesView = lazyWithRetry(() =>
  import("../features/workspace/RoutinesView").then((m) => ({ default: m.RoutinesView })),
);
const LazyLibraryView = lazyWithRetry(() =>
  import("../features/workspace/LibraryView").then((m) => ({ default: m.LibraryView })),
);
const LazyNotesWorkspace = lazyWithRetry(() =>
  import("../features/workspace/library/NotesWorkspace").then((m) => ({
    default: m.NotesWorkspace,
  })),
);
const LazyAttachmentPreviewModal = lazyWithRetry(() =>
  import("../features/preview/AttachmentPreviewModal").then((m) => ({
    default: m.AttachmentPreviewModal,
  })),
);
const LazyPluginCenterModal = lazyWithRetry(() =>
  import("../features/workspace/PluginsView").then((m) => ({ default: m.PluginCenterModal })),
);
const LazyEnterpriseCenterModal = lazyWithRetry(() =>
  import("../features/enterprise/EnterpriseCenterModal").then((m) => ({
    default: m.EnterpriseCenterModal,
  })),
);
import { nextActivityFocusSeq } from "../features/activity/BotActivityLog";
import { BotInspector } from "../features/workspace/BotInspector";
import { toChatDraftReply, type DraftColleague } from "../lib/chat-drafts";
import { ComposerSessionBar } from "../features/workspace/ComposerSessionBar";
import { TaskConversationPane } from "../features/workspace/TaskConversationPane";
import { SettingsModal, type SettingsTabId } from "../features/settings/SettingsView";
import { VersionMismatchBanner } from "./VersionMismatchBanner";
import {
  resolveDeepLinkPanel,
  resolveDeepLinkTab,
} from "../features/settings/settingsNavigation";
import type { PluginCenterView } from "../features/workspace/PluginsView";
import type { EnterprisePanelId } from "../features/enterprise/EnterpriseCenterModal";
import { ProjectChatView, type ProjectChatViewHandle } from "../features/enterprise/ProjectChatView";
import { ProjectInspector } from "../features/enterprise/ProjectInspector";
import { createEnterpriseClient } from "../features/enterprise/client";
import type { ProjectSummaryView } from "../features/enterprise/types";
import { useEnterpriseBadge } from "../features/enterprise/useEnterpriseBadge";
import { useEnterpriseProjects } from "../features/enterprise/useEnterpriseProjects";
import { entTranslate } from "../i18n/enterprise";
import { useSidebarLayout } from "../features/workspace/useSidebarLayout";
import {
  DEFAULT_IN_APP_SHORTCUTS,
  formatBindingForDisplay,
  matchesShortcutBinding,
  type KeyboardShortcutsView,
} from "../lib/shortcuts";
import { dockAvatarDataUrl } from "../lib/dock-avatars";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../lib/theme";
import { syncGlassRegions, type GlassRegionSpec } from "../lib/glass";
import { BotSeatApiError } from "../lib/api-client";
import type {
  BotSummary,
  InspectorTarget,
  PreviewDocumentTarget,
  ScreenTakeoverInput,
} from "../lib/types";
import { useAuth } from "../stores/auth";
import { useEnterprisePolicy } from "../stores/enterprise-policy";
import { DurableSendProvider, useDurableSend, type IncomingAttachmentFile } from "../stores/durable-send";
import {
  isVisibleActiveRun,
  resolveBotDirectChannelId,
  useWorkspace,
  type WorkspaceNavSection,
} from "../stores/workspace";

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

function GroupAvatar({ index, large = false }: { index: number; large?: boolean }) {
  return (
    <span
      className="size-full rounded-full inline-flex items-center justify-center"
      style={{
        background: AVATAR_TONES[index % AVATAR_TONES.length],
        color: "var(--avatar-fg)",
        boxShadow: "var(--avatar-rim)",
      }}
    >
      <Users size={large ? 20 : 16} strokeWidth={1.75} />
    </span>
  );
}

function ProjectAvatar({ large = false }: { large?: boolean }) {
  return (
    <span
      className="size-full rounded-[10px] inline-flex items-center justify-center"
      style={{
        background: "var(--status-enterprise-bg)",
        color: "var(--status-enterprise-fg)",
        boxShadow: "inset 0 0 0 1px color-mix(in srgb, var(--status-enterprise-fg) 22%, transparent)",
      }}
    >
      <FolderKanban size={large ? 21 : 17} strokeWidth={1.85} />
    </span>
  );
}

function decodeBase64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/**
 * Sidebar subtitle for a bot row: with unread messages show the latest message, otherwise the
 * bot's profile line (title, then description); each falls back to the other when empty.
 */
export function botRosterPreview(
  bot: Pick<BotSummary, "title" | "description">,
  latestContent: string | null | undefined,
  unread: number,
): string {
  const messagePreview = formatMessagePreview(latestContent);
  const profilePreview = bot.title || bot.description || "";
  return unread > 0 ? messagePreview || profilePreview : profilePreview || messagePreview;
}

/** Strips basic markdown syntax and collapses line breaks into a single-line sidebar preview. */
function formatMessagePreview(raw: string | null | undefined): string {
  if (!raw) return "";
  return raw
    .replace(/^#{1,6}\s+/gm, "")
    .replace(/[*_`~>-]+/g, " ")
    .replace(/\|/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

interface SidebarRosterItem {
  id: string;
  kind: "bot" | "group" | "project";
  channelId: string;
  bot?: BotSummary;
  project?: ProjectSummaryView;
  name: string;
  preview: string;
  unread: number;
  muted: boolean;
  isWorking: boolean;
  updatedAt: string;
  /** `createdAt` of the conversation's latest message, when there is one. */
  lastMessageAt: string | null;
  avatarIndex: number;
}

/**
 * Sidebar timestamp for the latest message: `HH:mm` today, otherwise a calendar-based relative
 * age (`3天前`, `2个月前`, `1年前`).
 */
export function formatRosterTime(iso: string | null | undefined, locale: Locale, now = new Date()): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const startOf = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const days = Math.round((startOf(now) - startOf(d)) / 86_400_000);
  if (days <= 0) {
    return d.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", hour12: false });
  }
  const zh = locale === "zh-CN";
  if (days < 30) return zh ? `${days}天前` : `${days}d ago`;
  const months = (now.getFullYear() - d.getFullYear()) * 12 + now.getMonth() - d.getMonth();
  if (months < 12) {
    const m = Math.max(1, months);
    return zh ? `${m}个月前` : `${m}mo ago`;
  }
  const years = Math.max(1, Math.floor(months / 12));
  return zh ? `${years}年前` : `${years}y ago`;
}

/** Logical widths of docked panes backed by native glass (matches `.bs-sidebar-shell` / `.bs-inspector-shell`). */
const NATIVE_SIDEBAR_GLASS_WIDTH = 256;
const NATIVE_INSPECTOR_GLASS_WIDTH = 360;

/**
 * Manages mount + enter/exit visual presence so sidebars animate smoothly on open
 * and close, while staying unmounted when collapsed (avoiding hidden focus targets
 * and idle VNC/Voice connections).
 */
function usePresence(open: boolean, exitDurationMs = 340) {
  const [mounted, setMounted] = useState(open);
  const [shown, setShown] = useState(open);
  const mountedRef = useRef(mounted);

  if (open && !mounted) {
    setMounted(true);
  }
  mountedRef.current = mounted || open;

  useEffect(() => {
    if (open) {
      let raf2 = 0;
      const raf1 = window.requestAnimationFrame(() => {
        raf2 = window.requestAnimationFrame(() => {
          setShown(true);
        });
      });
      return () => {
        window.cancelAnimationFrame(raf1);
        window.cancelAnimationFrame(raf2);
      };
    }

    setShown(false);
    if (!mountedRef.current) {
      return;
    }
    const reducedMotion =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (reducedMotion) {
      setMounted(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setMounted(false);
    }, exitDurationMs);
    return () => {
      window.clearTimeout(timer);
    };
  }, [open, exitDurationMs]);

  return { mounted, shown };
}

/**
 * Viewports where a docked inspector would squeeze the 760px chat column (760 + 2x20 stream
 * padding + 1px canvas border + 360px inspector = 1161px, plus the 256px docked sidebar).
 */
const INSPECTOR_FLOAT_QUERY_WITH_SIDEBAR = "(max-width: 1416.98px)";
const INSPECTOR_FLOAT_QUERY_WITHOUT_SIDEBAR = "(max-width: 1160.98px)";

function matchesMedia(query: string): boolean {
  return typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia(query).matches
    : false;
}

/** Main canvas width taken by each docked pane (see `.bs-sidebar-shell` / `.bs-inspector-shell`). */
const DOCKED_SIDEBAR_WIDTH = 256;
const DOCKED_INSPECTOR_WIDTH = 360; // border-box: the 1px border is inside the 360px
/** Slide duration (`--duration-slide`) plus the two-frame `usePresence` enter delay and slack. */
const PANE_SLIDE_MS = 400;
/**
 * How long after the slide the transcript keeps pinning instantly: rich blocks (HTML preview
 * iframes, charts) report their new heights for the new width a few hundred ms later.
 */
const REFLOW_SETTLE_MS = 450;
/** Minimum gap kept between the sidebar row context menu and the window edges. */
const CONTEXT_MENU_VIEWPORT_PADDING = 8;

/**
 * Runs `change` (which re-wraps the chat column) without moving what the reader sees: a
 * transcript pinned to the bottom stays pinned, otherwise the message at the top of the
 * viewport keeps its position. WebKit has no CSS scroll anchoring to do this for us.
 */
function keepChatScrollAnchor(column: HTMLElement, scroller: HTMLElement, change: () => void) {
  const atBottom = scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= 2;
  let anchor: Element | null = null;
  let anchorTop = 0;
  // Long (windowed) transcripts already compensate for rows resizing above the viewport.
  const windowed = column.querySelector('[data-virtualized="true"]') !== null;
  if (!atBottom && !windowed) {
    const viewTop = scroller.getBoundingClientRect().top;
    const rows = column.querySelectorAll(".bs-transcript > :not([data-virtual-pad])");
    for (const row of Array.from(rows.length > 0 ? rows : column.children)) {
      const rect = row.getBoundingClientRect();
      if (rect.height > 0 && rect.bottom > viewTop) {
        anchor = row;
        anchorTop = rect.top;
        break;
      }
    }
  }
  change();
  if (atBottom) {
    scroller.scrollTop = scroller.scrollHeight - scroller.clientHeight;
  } else if (anchor?.isConnected) {
    scroller.scrollTop += anchor.getBoundingClientRect().top - anchorTop;
  }
}

/**
 * While a docked pane slides in or out, the main canvas width animates every frame. Left alone,
 * the chat column follows it and re-wraps (and re-lays out) the whole transcript each frame,
 * which is what drops frames. Holding the column at the narrower of its start and end widths
 * for the slide makes the text wrap once (at the start when narrowing, at the end when
 * widening) while the panes still animate.
 */
function useChatColumnWidthLock(
  mainRef: RefObject<HTMLElement | null>,
  sidebarOpen: boolean,
  sidebarDocked: boolean,
  inspectorOpen: boolean,
  inspectorDocked: boolean,
) {
  const prevRef = useRef({ sidebarOpen, inspectorOpen });
  const timerRef = useRef(0);
  const settleTimerRef = useRef(0);
  // While a lock is held: the lock width and the column's available width once all slides end.
  const lockRef = useRef<{ width: number; endAvailable: number } | null>(null);
  useLayoutEffect(() => {
    const prev = prevRef.current;
    prevRef.current = { sidebarOpen, inspectorOpen };
    // `delta`: change of the main canvas width between the slides' end states.
    // `measuredDelta`: the same from the panes' current widths. A pane that just mounted in its
    // closed state already takes its 1px border, so this is what the column actually gains or
    // loses from here.
    let delta = 0;
    let measuredDelta = 0;
    const paneWidth = (selector: string) =>
      document.querySelector(selector)?.getBoundingClientRect().width ?? 0;
    if (sidebarDocked && prev.sidebarOpen !== sidebarOpen) {
      const now = paneWidth(".bs-sidebar-shell");
      delta += sidebarOpen ? -DOCKED_SIDEBAR_WIDTH : DOCKED_SIDEBAR_WIDTH;
      measuredDelta += sidebarOpen ? now - DOCKED_SIDEBAR_WIDTH : now;
    }
    if (inspectorDocked && prev.inspectorOpen !== inspectorOpen) {
      const now = paneWidth('[data-testid="workspace-inspector"]');
      delta += inspectorOpen ? -DOCKED_INSPECTOR_WIDTH : DOCKED_INSPECTOR_WIDTH;
      measuredDelta += inspectorOpen ? now - DOCKED_INSPECTOR_WIDTH : now;
    }
    const main = mainRef.current;
    if (delta === 0 || !main) return;
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    const column = main.querySelector<HTMLElement>("[data-chat-column]");
    const scroller = column?.parentElement;
    if (!column || !scroller) return;
    let current: number;
    let endAvailable: number;
    if (lockRef.current) {
      // Toggled again mid-slide: measured widths are mid-animation (and already clamped), so
      // chain from the previous slide's end state instead.
      current = lockRef.current.width;
      endAvailable = lockRef.current.endAvailable + delta;
    } else {
      const style = window.getComputedStyle(scroller);
      const available =
        scroller.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      current = column.getBoundingClientRect().width;
      endAvailable = available + measuredDelta;
    }
    // Exactly the end-state width, so releasing the lock changes nothing.
    const lock = Math.max(0, Math.min(current, endAvailable));
    lockRef.current = { width: lock, endAvailable };
    // While set, `useStickToBottom` pins instantly instead of easing toward the new bottom.
    main.dataset.chatReflow = "";
    keepChatScrollAnchor(column, scroller, () => {
      main.style.setProperty("--bs-chat-max", `${lock}px`);
    });
    window.clearTimeout(timerRef.current);
    window.clearTimeout(settleTimerRef.current);
    timerRef.current = window.setTimeout(() => {
      lockRef.current = null;
      keepChatScrollAnchor(column, scroller, () => {
        main.style.removeProperty("--bs-chat-max");
      });
      settleTimerRef.current = window.setTimeout(() => {
        delete main.dataset.chatReflow;
      }, REFLOW_SETTLE_MS);
    }, PANE_SLIDE_MS);
  }, [mainRef, sidebarOpen, sidebarDocked, inspectorOpen, inspectorDocked]);
  useEffect(
    () => () => {
      window.clearTimeout(timerRef.current);
      window.clearTimeout(settleTimerRef.current);
    },
    [],
  );
}

/**
 * Coordinates desktop overlay surfaces (`ScreenBot`, `BotDock`, and standalone robot screen
 * windows) with the main window's active account scope, snapshot state, transcription/VNC APIs,
 * and workspace-level `DurableSendProvider`.
 */
function DesktopOverlayBridge({
  locale,
  appearance,
  accent,
  enterprisePaused,
}: {
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  enterprisePaused: boolean;
}) {
  const { api, bridge, session, isHostedWeb } = useAuth();
  const { snapshot, activity, unreadByChannel, selectBot, setActiveSection } = useWorkspace();
  const enterprisePolicy = useEnterprisePolicy();
  const durableSend = useDurableSend();
  const activePopoutLeasesRef = useRef(
    new Map<string, { controlId: string; generation: number }>(),
  );
  const botScreenClosedEpochRef = useRef(new Map<string, number>());
  const botScreenScopeEpochRef = useRef(0);

  // Keep latest reactive references in refs so event subscriptions mount ONCE (zero listener leak)
  const latestRef = useRef({ api, session, snapshot, durableSend, selectBot, setActiveSection });
  latestRef.current = { api, session, snapshot, durableSend, selectBot, setActiveSection };

  // Seed an unconfigured account once. A different device must respect the server zone.
  const lastSyncedTimeZoneRef = useRef<string | null>(null);
  useEffect(() => {
    if (!api?.patchTimeZone || !session) return;
    let active = true;
    const syncDetectedTimeZone = async () => {
      let localTz = "";
      try {
        localTz = Intl.DateTimeFormat().resolvedOptions().timeZone?.trim() ?? "";
      } catch {
        localTz = "";
      }
      if (!localTz) return;
      const syncKey = `${session.authScope}:${localTz}`;
      if (lastSyncedTimeZoneRef.current === syncKey) return;
      try {
        const current = api.getTimeZone ? await api.getTimeZone().catch(() => null) : null;
        if (!active || !current) return;
        if (current.detectedTimeZone || current.overrideTimeZone) {
          lastSyncedTimeZoneRef.current = syncKey;
          return;
        }
        await api.patchTimeZone?.({ detectedTimeZone: localTz });
        if (active) {
          lastSyncedTimeZoneRef.current = syncKey;
        }
      } catch {
        // Ignore transient network errors; next focus or settings load will retry.
      }
    };
    void syncDetectedTimeZone();
    const onFocusOrVisible = () => {
      if (document.visibilityState === "visible") {
        void syncDetectedTimeZone();
      }
    };
    window.addEventListener("focus", onFocusOrVisible);
    document.addEventListener("visibilitychange", onFocusOrVisible);
    return () => {
      active = false;
      window.removeEventListener("focus", onFocusOrVisible);
      document.removeEventListener("visibilitychange", onFocusOrVisible);
    };
  }, [api, session]);

  // Uploaded Bot avatars as small data URLs: the floating BotDock windows have no session to fetch them.
  const [dockAvatars, setDockAvatars] = useState<Record<string, string>>({});
  useEffect(() => {
    if (isHostedWeb || !session || !snapshot) return;
    let cancelled = false;
    void (async () => {
      const found: Record<string, string> = {};
      for (const b of snapshot.bots) {
        if (!b.avatarUrl) continue;
        const dataUrl = await dockAvatarDataUrl(b.avatarUrl, session.serverUrl, session.token ?? null);
        if (dataUrl) found[b.id] = dataUrl;
      }
      if (cancelled) return;
      setDockAvatars((prev) => {
        const same =
          Object.keys(found).length === Object.keys(prev).length &&
          Object.entries(found).every(([id, url]) => prev[id] === url);
        return same ? prev : found;
      });
    })();
    return () => {
      cancelled = true;
    };
  }, [isHostedWeb, session, snapshot]);

  // Publish active account roster & BotDock state to Rust host
  useEffect(() => {
    if (isHostedWeb || !session || !snapshot) return;
    const bots = snapshot.bots.map((b, idx) => ({
      id: b.id,
      name: b.name,
      title: b.title ?? null,
      isPrimary: b.isPrimary ?? idx === 0,
      icon: b.icon ?? null,
      color: b.color ?? null,
      avatarDataUrl: dockAvatars[b.id] ?? null,
    }));

    void bridge
      .publishScreenBotRoster?.({
        accountScope: session.authScope,
        locale,
        appearance,
        bots,
      })
      .catch(() => {});

    const visibleActiveRuns = snapshot.activeRuns.filter(isVisibleActiveRun);
    const activeBotIds = new Set(visibleActiveRuns.map((r) => r.botId));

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
          running: b.status === "running" || activeBotIds.has(b.id),
          channelId: directChan?.id ?? null,
          icon: b.icon ?? null,
          color: b.color ?? null,
          avatarDataUrl: dockAvatars[b.id] ?? null,
        };
      })
      .filter((item) => item.messages + item.goals > 0);

    const roster = snapshot.bots.map((b, idx) => ({
      id: b.id,
      name: b.name,
      title: b.title ?? null,
      isPrimary: b.isPrimary ?? idx === 0,
      channelId:
        snapshot.channels.find(
          (c) => c.kind === "direct" && (c.name === b.name || c.id.includes(b.id)),
        )?.id ?? null,
      icon: b.icon ?? null,
      color: b.color ?? null,
      avatarDataUrl: dockAvatars[b.id] ?? null,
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
        anyRunning: visibleActiveRuns.length > 0,
      })
      .catch(() => {});
  }, [bridge, isHostedWeb, session, snapshot, activity, unreadByChannel, locale, appearance, dockAvatars]);

  // Keep open standalone robot screen windows synced with theme, locale, policy, and bot names.
  useEffect(() => {
    if (isHostedWeb || !bridge.isDesktop || !session || !api) return;
    const botNames: Record<string, string> = {};
    for (const bot of snapshot?.bots ?? []) {
      botNames[bot.id] = bot.name;
    }
    void bridge
      .updateBotScreenContext?.({
        locale,
        appearance,
        accent,
        enterprisePaused,
        baseUrl: api.getBaseUrl?.() ?? "",
        supportsClipboard: Boolean(api.screenClipboard),
        policy: {
          allowView:
            enterprisePolicy?.computerAccess?.allowView !== false &&
            enterprisePolicy?.computerAccess?.allowVnc !== false,
          allowTakeover:
            enterprisePolicy?.computerAccess?.allowControl !== false &&
            enterprisePolicy?.computerAccess?.allowTakeover !== false,
          allowClipboardCopy: enterprisePolicy?.fileTransfer?.allowClipboardCopy !== false,
          allowClipboardPaste: enterprisePolicy?.fileTransfer?.allowClipboardPaste !== false,
        },
        botNames,
      })
      .catch(() => {});
  }, [
    api,
    appearance,
    accent,
    bridge,
    enterprisePaused,
    enterprisePolicy,
    isHostedWeb,
    locale,
    session,
    snapshot?.bots,
  ]);

  // Close standalone robot screen windows and release any active takeover leases on space switch.
  useEffect(() => {
    if (isHostedWeb || !bridge.isDesktop) return;
    const authScope = session?.authScope ?? "";
    const scopedApi = api;
    return () => {
      if (!authScope) return;
      botScreenScopeEpochRef.current += 1;
      for (const [botId, lease] of activePopoutLeasesRef.current.entries()) {
        void scopedApi
          ?.setScreenTakeover(botId, {
            active: false,
            controlId: lease.controlId,
            generation: lease.generation,
          })
          .catch(() => {});
      }
      activePopoutLeasesRef.current.clear();
      void bridge.closeAllBotScreenWindows?.().catch(() => {});
    };
  }, [api, bridge, isHostedWeb, session?.authScope]);

  // Clear overlays on unmount, sign-out, or page reload to enforce instant accountEpoch revocation
  useEffect(() => {
    if (isHostedWeb) return;
    const clearOverlays = () => {
      botScreenScopeEpochRef.current += 1;
      void bridge.publishScreenBotRoster?.(null).catch(() => {});
      void bridge.publishBotDockState?.(null).catch(() => {});
      const curApi = latestRef.current.api;
      for (const [botId, lease] of activePopoutLeasesRef.current.entries()) {
        void curApi
          ?.setScreenTakeover(botId, {
            active: false,
            controlId: lease.controlId,
            generation: lease.generation,
          })
          .catch(() => {});
      }
      activePopoutLeasesRef.current.clear();
      void bridge.closeAllBotScreenWindows?.().catch(() => {});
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
                payload.content,
                botName,
                uploaded,
                {
                  botId: payload.botId,
                  botSpecified: payload.botSpecified,
                  clientRequestId: payload.nonce,
                  kind: "auto",
                },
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

    const unsubBotScreen = bridge.subscribeBotScreenEvents?.({
      onClosed: (payload) => {
        const prevEpoch = botScreenClosedEpochRef.current.get(payload.botId) ?? 0;
        botScreenClosedEpochRef.current.set(payload.botId, prevEpoch + 1);
        const lease = activePopoutLeasesRef.current.get(payload.botId);
        if (!lease) return;
        activePopoutLeasesRef.current.delete(payload.botId);
        void latestRef.current.api
          ?.setScreenTakeover(payload.botId, {
            active: false,
            controlId: lease.controlId,
            generation: lease.generation,
          })
          .catch(() => {});
      },
      onRpcRequest: (payload) => {
        const curApi = latestRef.current.api;
        const replyError = (err: unknown) => {
          if (err instanceof BotSeatApiError) {
            void bridge
              .replyBotScreenRpc?.({
                requestId: payload.requestId,
                ok: false,
                error: {
                  message: err.message,
                  code: err.code,
                  status: err.status,
                },
              })
              .catch(() => {});
            return;
          }
          const status =
            err && typeof err === "object" && "status" in err && typeof (err as { status?: unknown }).status === "number"
              ? (err as { status: number }).status
              : null;
          const code =
            err && typeof err === "object" && "code" in err && typeof (err as { code?: unknown }).code === "string"
              ? (err as { code: string }).code
              : null;
          void bridge
            .replyBotScreenRpc?.({
              requestId: payload.requestId,
              ok: false,
              error: {
                message: err instanceof Error ? err.message : String(err),
                code,
                status,
              },
            })
            .catch(() => {});
        };

        if (!curApi) {
          replyError(new BotSeatApiError({ status: 401, code: "not_signed_in", message: "Not signed in" }));
          return;
        }

        const run = async () => {
          if (payload.method === "issueVncTicket") {
            const rawLease = payload.params?.lease as
              | { controlId: string; generation: number }
              | null
              | undefined;
            const data = await curApi.issueVncTicket(
              payload.botId,
              rawLease ?? undefined,
            );
            await bridge.replyBotScreenRpc?.({
              requestId: payload.requestId,
              ok: true,
              data,
            });
            return;
          }

          if (payload.method === "setScreenTakeover") {
            const input = payload.params?.input as ScreenTakeoverInput | undefined;
            if (!input) {
              throw new Error("Missing takeover input");
            }
            const closedEpoch = botScreenClosedEpochRef.current.get(payload.botId) ?? 0;
            const scopeEpoch = botScreenScopeEpochRef.current;
            const data = await curApi.setScreenTakeover(payload.botId, input);
            if (input.active) {
              const taken = {
                controlId: input.controlId,
                generation: data.controlSession.generation,
              };
              if (
                botScreenScopeEpochRef.current !== scopeEpoch ||
                (botScreenClosedEpochRef.current.get(payload.botId) ?? 0) !== closedEpoch
              ) {
                void curApi
                  .setScreenTakeover(payload.botId, { active: false, ...taken })
                  .catch(() => {});
              } else {
                activePopoutLeasesRef.current.set(payload.botId, taken);
              }
            } else {
              activePopoutLeasesRef.current.delete(payload.botId);
            }
            await bridge.replyBotScreenRpc?.({
              requestId: payload.requestId,
              ok: true,
              data,
            });
            return;
          }

          if (payload.method === "screenClipboard") {
            if (!curApi.screenClipboard) {
              throw new Error("Clipboard sync is not supported");
            }
            const input = payload.params?.input as
              | {
                  operation: "copy" | "paste";
                  text?: string;
                  controlId: string;
                  generation: number;
                }
              | undefined;
            if (!input) {
              throw new Error("Missing clipboard input");
            }
            const data = await curApi.screenClipboard(payload.botId, input);
            await bridge.replyBotScreenRpc?.({
              requestId: payload.requestId,
              ok: true,
              data,
            });
            return;
          }

          throw new Error(`Unsupported RPC method: ${String(payload.method)}`);
        };

        void run().catch(replyError);
      },
    });

    return () => {
      unsubScreenBot?.();
      unsubBotDock?.();
      unsubBotScreen?.();
    };
  }, [bridge, isHostedWeb]);

  return null;
}

interface SpaceRemovalTarget {
  space: SavedSpace;
  name: string;
}

function AccountSpaceList({
  locale,
  onRequestRemove,
}: {
  locale: Locale;
  onRequestRemove: (target: SpaceRemovalTarget) => void;
}) {
  const { session, isHostedWeb, savedSpaces, switchSpace, enterDemoMode, busy } = useAuth();
  const [error, setError] = useState<AppMessageKey | null>(null);
  const t = (key: AppMessageKey) => translate(locale, key);
  if (!session || (session.mode === "live" && isHostedWeb)) return null;

  const spaces = session.mode === "demo"
    ? (["personal", "enterprise"] as const).map((spaceKind) => ({
        spaceKind,
        current: session.spaceKind === spaceKind,
        name: t(spaceKind === "personal" ? "personalSpace" : "enterpriseSpace"),
        address: "",
        select: () => enterDemoMode(spaceKind),
        space: null,
      }))
    : savedSpaces.map((space) => ({
        spaceKind: space.spaceKind,
        current: space.serverUrl === session.serverUrl && (!space.userId || space.userId === session.user?.id),
        name: space.spaceKind === "enterprise"
          ? space.enterpriseName || t("enterpriseSpace")
          : readPersonalSpaceName(space.serverUrl, space.userId) || t("personalSpace"),
        address: space.serverUrl,
        select: () => switchSpace(space),
        space,
      }));

  return (
    <>
      <DropdownMenuSeparator />
      <DropdownMenuLabel aria-live="polite">
        {busy ? t("loading") : t("switchSpace")}
      </DropdownMenuLabel>
      {spaces.map(({ spaceKind, current, name, address, select, space }) => {
        const Icon = spaceKind === "enterprise" ? Building2 : UserRound;
        const removable = !current && space !== null;
        return (
          <DropdownMenuItem
            key={address || spaceKind}
            icon={<Icon strokeWidth={1.75} />}
            aria-current={current || undefined}
            disabled={busy}
            title={address || name}
            className={cn("group/space", address && "min-h-11")}
            onKeyDown={(event) => {
              if (!removable || (event.key !== "Delete" && event.key !== "Backspace")) return;
              event.preventDefault();
              onRequestRemove({ space, name });
            }}
            onSelect={(event) => {
              if (current) return;
              event.preventDefault();
              setError(null);
              void select().then((result) => {
                if (result) setError(result === "expired" ? "spaceSignInExpired" : "spaceSwitchFailed");
              });
            }}
          >
            <span className="flex items-center gap-2">
              <span className="min-w-0 flex-1">
                <span className="block truncate">{name}</span>
                {address && (
                  <span className="block truncate text-[11px] leading-3.5 text-[var(--text-tertiary)]">{address}</span>
                )}
              </span>
              {current && <Check className="size-4 shrink-0 text-accent-text" aria-hidden="true" />}
              {removable && (
                <button
                  type="button"
                  tabIndex={-1}
                  aria-label={`${t("removeSpace")}: ${name}`}
                  title={t("removeSpace")}
                  data-testid="account-space-remove"
                  className="grid size-6 shrink-0 place-items-center rounded-md text-[var(--text-tertiary)] opacity-0 transition-opacity hover:bg-surface-active hover:text-[var(--text-primary)] group-hover/space:opacity-100 group-data-[highlighted]/space:opacity-100 [@media(hover:none)]:opacity-100"
                  onClick={(event) => {
                    // Keep the row's own select handler from switching to this space.
                    event.preventDefault();
                    event.stopPropagation();
                    onRequestRemove({ space, name });
                  }}
                >
                  <X className="size-3.5" strokeWidth={2} aria-hidden="true" />
                </button>
              )}
            </span>
          </DropdownMenuItem>
        );
      })}
      {error && <p role="alert" className="px-2 py-1 text-caption text-[var(--status-danger-fg)]">{t(error)}</p>}
    </>
  );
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
    busy, updateSessionUser, removeSpace,
  } = useAuth();
  const {
    snapshot,
    loading,
    loadError,
    transport,
    reconnectSeq,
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
    enterpriseEventSeq,
    projectKnowledgeEventSeqByProject,
    projectScheduleEventSeq,
    botTasksByBot,
    sideChatsByBot,
    activeSideChatByBot,
    parallelTasksUnsupported,
    sideChatsUnsupported,
    taskEventSeq,
    refreshBotTasks,
    openSideChat,
    returnToPrimaryDm,
    createSideChat,
    renameSideChat,
    closeSideChat,
    deleteSideChat,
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
  } = useWorkspace();

  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
      return window.matchMedia("(max-width: 767px)").matches;
    }
    return false;
  });
  const [isWideViewport, setIsWideViewport] = useState<boolean>(() => {
    if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
      return window.matchMedia("(min-width: 1280px)").matches;
    }
    return false;
  });
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(min-width: 1280px)");
    const onChange = (e: MediaQueryListEvent) => setIsWideViewport(e.matches);
    setIsWideViewport(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  const [focusedTaskId, setFocusedTaskId] = useState<string | null>(null);
  const [sideChatRenameTarget, setSideChatRenameTarget] = useState<{
    botId: string;
    channelId: string;
    name: string;
  } | null>(null);
  const [sideChatRenameValue, setSideChatRenameValue] = useState("");
  const [sideChatDeleteTarget, setSideChatDeleteTarget] = useState<{
    botId: string;
    channelId: string;
  } | null>(null);
  const [sideChatDeleting, setSideChatDeleting] = useState(false);
  useEffect(() => {
    setFocusedTaskId(null);
    setSideChatRenameTarget(null);
    setSideChatDeleteTarget(null);
  }, [selectedBotId]);
  const [captureOpen, setCaptureOpen] = useState(false);
  const [captureSeq, setCaptureSeq] = useState(0);
  const goalRefresh = goalEventSeq + reconnectSeq;
  const goalBadge = useGoalBadge(
    enterprisePaused ? null : api, session?.authScope, activeSection === "outcomes", goalRefresh + captureSeq,
  );
  const [goalTarget, setGoalTarget] = useState<{
    id?: string | null;
    calendar?: boolean;
    libraryNoteId?: string | null;
    seq?: number;
  }>({});
  const handleInitialNoteConsumed = useCallback(() => {
    setGoalTarget((prev) =>
      prev.libraryNoteId ? { ...prev, libraryNoteId: null } : prev,
    );
  }, []);
  const [captureSaved, setCaptureSaved] = useState<string | null>(null);
  useEffect(() => {
    if (!captureSaved) return;
    const timer = window.setTimeout(() => setCaptureSaved(null), 2500);
    return () => window.clearTimeout(timer);
  }, [captureSaved, captureSeq]);
  useEffect(() => {
    if (activeSection !== "outcomes") setGoalTarget({});
  }, [activeSection]);
  const addButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    setCaptureOpen(false);
    setCaptureSaved(null);
    setGoalTarget({});
  }, [session?.authScope]);
  const sidebarPresence = usePresence(!sidebarCollapsed, 340);
  const inspectorPresence = usePresence(inspectorOpen, 340);
  // The inspector is docked on wide viewports and a drawer on narrow ones. Mount only one of
  // them so the bot's computer never opens two VNC connections.
  const [inspectorNarrow, setInspectorNarrow] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 1023px)").matches
      : false,
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const query = window.matchMedia("(max-width: 1023px)");
    const onChange = () => setInspectorNarrow(query.matches);
    onChange();
    query.addEventListener?.("change", onChange);
    return () => query.removeEventListener?.("change", onChange);
  }, []);
  // Docking the inspector takes 360px from the main canvas. When the chat column (760px plus
  // the stream's 2x20px padding and the canvas' 1px border) still fits next to it, dock it: the
  // column only re-centers. Otherwise float it over the chat like the narrow-window drawer, so
  // the transcript never re-wraps. The left sidebar state is the one at the time the inspector
  // opened; toggling the sidebar while it is open does not swap (and remount) the inspector.
  const [dockedInspectorFits, setDockedInspectorFits] = useState(() => ({
    withSidebar: !matchesMedia(INSPECTOR_FLOAT_QUERY_WITH_SIDEBAR),
    withoutSidebar: !matchesMedia(INSPECTOR_FLOAT_QUERY_WITHOUT_SIDEBAR),
  }));
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const withSidebar = window.matchMedia(INSPECTOR_FLOAT_QUERY_WITH_SIDEBAR);
    const withoutSidebar = window.matchMedia(INSPECTOR_FLOAT_QUERY_WITHOUT_SIDEBAR);
    const onChange = () =>
      setDockedInspectorFits({
        withSidebar: !withSidebar.matches,
        withoutSidebar: !withoutSidebar.matches,
      });
    onChange();
    withSidebar.addEventListener?.("change", onChange);
    withoutSidebar.addEventListener?.("change", onChange);
    return () => {
      withSidebar.removeEventListener?.("change", onChange);
      withoutSidebar.removeEventListener?.("change", onChange);
    };
  }, []);
  const [inspectorSidebarOpen, setInspectorSidebarOpen] = useState(!sidebarCollapsed);
  useEffect(() => {
    if (!inspectorPresence.mounted) setInspectorSidebarOpen(!sidebarCollapsed);
  }, [inspectorPresence.mounted, sidebarCollapsed]);
  const inspectorFloating =
    inspectorNarrow ||
    !(inspectorSidebarOpen ? dockedInspectorFits.withSidebar : dockedInspectorFits.withoutSidebar);
  // Native glass only shows through the transparent sidebar (and the docked inspector while it
  // fades); the opaque canvas hides the rest. Limit the native sheet to those strips so the
  // window server stops re-rendering a full-window Liquid Glass layer every frame.
  const nativeGlassActive =
    desktopHost && !glassDisabled && (glassBackend === "liquid-glass" || glassBackend === "visual-effect");
  const inspectorDockedGlass = inspectorPresence.mounted && activeSection === "chat" && !inspectorFloating;
  const mainCanvasRef = useRef<HTMLElement | null>(null);
  const [sidebarDocked, setSidebarDocked] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(min-width: 768px)").matches
      : true,
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const query = window.matchMedia("(min-width: 768px)");
    const onChange = () => setSidebarDocked(query.matches);
    onChange();
    query.addEventListener?.("change", onChange);
    return () => query.removeEventListener?.("change", onChange);
  }, []);
  useEffect(() => {
    if (!nativeGlassActive) return;
    const height = window.innerHeight;
    const regions: GlassRegionSpec[] = [
      { id: "sidebar", x: 0, y: 0, width: NATIVE_SIDEBAR_GLASS_WIDTH, height },
    ];
    if (inspectorDockedGlass) {
      const width = Math.min(NATIVE_INSPECTOR_GLASS_WIDTH, window.innerWidth);
      regions.push({ id: "inspector", x: window.innerWidth - width, y: 0, width, height });
    }
    void syncGlassRegions(regions).catch(() => undefined);
  }, [nativeGlassActive, inspectorDockedGlass]);
  useEffect(() => {
    if (!nativeGlassActive) return;
    return () => {
      void syncGlassRegions([
        { id: "window_frame", x: 0, y: 0, width: window.innerWidth, height: window.innerHeight },
      ]).catch(() => undefined);
    };
  }, [nativeGlassActive]);
  // Single source of truth for the footer "Connect apps" pill: drives both the
  // pill expansion and hiding the account text, so the two never desync.
  const [connectHover, setConnectHover] = useState(false);
  const [connectFocus, setConnectFocus] = useState(false);
  const [pluginsOpen, setPluginsOpen] = useState(false);
  const [enterpriseCenterOpen, setEnterpriseCenterOpen] = useState(false);
  const [enterpriseCenterPanel, setEnterpriseCenterPanel] = useState<EnterprisePanelId>("delegations");
  const [enterpriseCenterFocusProjectId, setEnterpriseCenterFocusProjectId] = useState<string | null>(null);
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [enterpriseLocalRefreshSeq, setEnterpriseLocalRefreshSeq] = useState(0);
  const [projectKnowledgeLocalSeqByProject, setProjectKnowledgeLocalSeqByProject] = useState<
    Record<string, number>
  >({});
  const projectChatRef = useRef<ProjectChatViewHandle | null>(null);
  const [pluginsInitialView, setPluginsInitialView] = useState<PluginCenterView>("featured");
  const [storageComposerRefreshSeq, setStorageComposerRefreshSeq] = useState(0);
  const connectExpanded = pluginsOpen || connectHover || connectFocus;
  useEffect(() => {
    if (sidebarPresence.shown) return;
    setConnectHover(false);
    setConnectFocus(false);
  }, [sidebarPresence.shown]);
  useEffect(() => {
    const reset = () => setConnectHover(false);
    window.addEventListener("blur", reset);
    return () => window.removeEventListener("blur", reset);
  }, []);
  const [searchQuery, setSearchQuery] = useState("");
  /** Bot/run the activity log should show, set by clicking a bot's live status in chat. */
  const [activityFocus, setActivityFocus] = useState<{
    botId: string;
    runId: string | null;
    seq: number;
  } | null>(null);
  const [shortcuts, setShortcuts] = useState<KeyboardShortcutsView>({
    bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
    screenbotShortcut: "DoubleCommand",
    recording: false,
  });
  const [shortcutRecording, setShortcutRecording] = useState(false);
  const [stopBranchSignal, setStopBranchSignal] = useState(0);
  const [dictationSignal, setDictationSignal] = useState(0);
  // Standalone Fn dictation (macOS, Spec 012.1): the host forwards Fn down/up to this window.
  const [fnDictation, setFnDictation] = useState<{ pressed: boolean; seq: number } | null>(null);
  useEffect(() => {
    if (!bridge.subscribeFnDictation) return;
    let seq = 0;
    return bridge.subscribeFnDictation((pressed) => {
      seq += 1;
      setFnDictation({ pressed, seq });
    });
  }, [bridge]);
  const [previewDoc, setPreviewDoc] = useState<PreviewDocumentTarget | null>(null);
  useEffect(() => { setPreviewDoc(null); }, [selectedChannelId, session?.authScope]);
  const [queuedPrompt, setQueuedPrompt] = useState<{ botId?: string; id: number; text: string; file?: IncomingAttachmentFile; colleague?: DraftColleague } | null>(null);
  const consumePrompt = useCallback(() => setQueuedPrompt(null), []);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [featureSettingsSeq, setFeatureSettingsSeq] = useState(0);
  const [deepLinkSettingsTab, setDeepLinkSettingsTab] = useState<SettingsTabId | null>(null);
  const [deepLinkSettingsPanel, setDeepLinkSettingsPanel] = useState<string | null>(null);
  const desktopUpdatesEnabled = bridge.isDesktop && !isHostedWeb;
  const desktopUpdate = useAccountMenuUpdate(bridge, desktopUpdatesEnabled, locale);
  const desktopUpdateDescriptionId = useId();
  const [trayNoticeOpen, setTrayNoticeOpen] = useState(false);
  const [createBotOpen, setCreateBotOpen] = useState(false);
  const [newBotName, setNewBotName] = useState("");
  const [newBotTitle, setNewBotTitle] = useState("");
  const [creatingBot, setCreatingBot] = useState(false);
  const [createBotError, setCreateBotError] = useState<string | null>(null);
  const [clearBotTarget, setClearBotTarget] = useState<BotSummary | null>(null);
  const [clearingBot, setClearingBot] = useState(false);
  const [clearBotError, setClearBotError] = useState<string | null>(null);
  const [deleteBotTarget, setDeleteBotTarget] = useState<BotSummary | null>(null);
  const [removeSpaceTarget, setRemoveSpaceTarget] = useState<SpaceRemovalTarget | null>(null);
  const [deletingBot, setDeletingBot] = useState(false);
  const [deleteBotError, setDeleteBotError] = useState<string | null>(null);
  const [disbandGroupTarget, setDisbandGroupTarget] = useState<{ id: string; name: string } | null>(
    null,
  );
  const [disbandingGroup, setDisbandingGroup] = useState(false);
  const [disbandGroupError, setDisbandGroupError] = useState<string | null>(null);
  const [libraryRefreshSeq, setLibraryRefreshSeq] = useState(0);
  const [contextMenu, setContextMenu] = useState<{
    itemId: string;
    x: number;
    y: number;
  } | null>(null);

  // Pins and sections are stored on the server so desktop, hosted web and mobile share them.
  const sidebarLayout = useSidebarLayout(api, session?.authScope ?? "default");
  const { pinnedIds, sections: sidebarSections, sectionByChannel } = sidebarLayout;
  const togglePinItem = sidebarLayout.togglePinned;
  const [editingSectionId, setEditingSectionId] = useState<string | null>(null);
  const [sectionNameDraft, setSectionNameDraft] = useState("");

  const startEditingSection = (sectionId: string, name: string) => {
    setSectionNameDraft(name);
    setEditingSectionId(sectionId);
  };

  const commitSectionName = () => {
    if (editingSectionId) sidebarLayout.renameSection(editingSectionId, sectionNameDraft);
    setEditingSectionId(null);
  };

  const createSectionFor = (itemId?: string) => {
    const name = t("sectionDefaultName");
    const sectionId = sidebarLayout.createSection(name, itemId);
    startEditingSection(sectionId, name);
  };

  useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [contextMenu]);

  // Keep the cursor-anchored menu fully inside the window: shift it left/up
  // when it would overflow the right/bottom edge (measured before paint).
  const contextMenuRef = useRef<HTMLDivElement | null>(null);
  const [contextMenuPos, setContextMenuPos] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const menu = contextMenuRef.current;
    if (!contextMenu || !menu) {
      setContextMenuPos(null);
      return;
    }
    const pad = CONTEXT_MENU_VIEWPORT_PADDING;
    const maxLeft = Math.max(pad, window.innerWidth - menu.offsetWidth - pad);
    const maxTop = Math.max(pad, window.innerHeight - menu.offsetHeight - pad);
    setContextMenuPos({
      left: Math.min(Math.max(pad, contextMenu.x), maxLeft),
      top: Math.min(Math.max(pad, contextMenu.y), maxTop),
    });
  }, [contextMenu]);

  const t = (key: AppMessageKey) => translate(locale, key);
  const goalHint = goalBadge.count ? `${t("goalNeedsMe")} · ${goalBadge.count}` : undefined;

  const isEnterprise =
    session?.spaceKind === "enterprise" ||
    snapshot?.spaceContext.spaceType === "enterprise" ||
    Boolean(snapshot?.capabilities.modelSettingsHidden);
  // Personal spaces never mount the enterprise center and never poll its endpoints.
  const enterprisePanelRefresh = enterpriseEventSeq + reconnectSeq;
  const enterpriseBadgeRefresh = enterprisePanelRefresh + enterpriseLocalRefreshSeq;
  const enterpriseBadge = useEnterpriseBadge(
    enterprisePaused ? null : api,
    isEnterprise,
    enterpriseBadgeRefresh,
  );
  const {
    participatingProjects,
    reload: reloadEnterpriseProjects,
  } = useEnterpriseProjects(
    api,
    isEnterprise,
    enterprisePaused,
    enterprisePanelRefresh,
    session?.token,
  );
  const enterpriseClient = useMemo(
    () => (isEnterprise && api ? createEnterpriseClient(api, session?.token) : null),
    [isEnterprise, api, session?.token],
  );
  useEffect(() => {
    if (!isEnterprise) setSelectedProjectId(null);
  }, [isEnterprise, session?.authScope]);
  const selectedProject =
    isEnterprise && selectedProjectId
      ? participatingProjects.find((p) => p.projectId === selectedProjectId) ?? null
      : null;
  const projectReadStateRef = useRef({
    serverUnread,
    unreadCount: selectedProject?.unreadCount ?? 0,
  });
  projectReadStateRef.current = {
    serverUnread,
    unreadCount: selectedProject?.unreadCount ?? 0,
  };
  const handleMarkProjectChatRead = useCallback(
    (cid: string) => {
      const { serverUnread: unreadMap, unreadCount } = projectReadStateRef.current;
      const u = unreadMap?.[cid];
      // Project messages (e.g. system notices or relayed human posts) may not create
      // channel notifications, so also mark read when the project itself reports unread.
      // Empty cursors let the server advance to the latest message/notification.
      if (api?.markChannelRead && (u || unreadCount > 0)) {
        void api
          .markChannelRead(cid, u?.throughSequence ?? "", u?.throughNotificationSequence ?? "")
          .then(() => {
            refreshUnread();
            reloadEnterpriseProjects();
          })
          .catch(() => {});
      }
    },
    [api, refreshUnread, reloadEnterpriseProjects],
  );

  const selectedChannel =
    snapshot?.channels.find((c) => c.id === selectedChannelId) ?? snapshot?.channels[0] ?? null;
  // A bootstrap refresh may restore a default bot while the selected channel is still a group.
  const group = selectedChannel?.kind === "group" && selectedChannel.id === selectedChannelId
    ? {
        kind: "group" as const,
        id: selectedChannel.id,
        name: selectedChannel.name || selectedChannel.id,
        description: selectedChannel.description ?? null,
        groupMode: selectedChannel.groupMode,
        coordinatorBotId: selectedChannel.coordinatorBotId ?? null,
        wakePolicy: selectedChannel.wakePolicy,
        notificationsMuted: selectedChannel.notificationsMuted,
        hasAvatar: selectedChannel.hasAvatar,
        avatarUrl: selectedChannel.avatarUrl ?? null,
        updatedAt: selectedChannel.updatedAt,
      }
    : null;
  const selectedBot = group
    ? null
    : snapshot?.bots.find((b) => b.id === selectedBotId) ??
      (selectedChannelId
        ? snapshot?.bots.find((b) => resolveBotDirectChannelId(b, snapshot) === selectedChannelId) ?? null
        : snapshot?.bots[0] ?? null);
  const activityBot =
    (activityFocus && snapshot?.bots.find((b) => b.id === activityFocus.botId)) || selectedBot;

  const [routineFocus, setRoutineFocus] = useState<{ routineId: string; seq: number } | null>(null);

  // A focus picked from one conversation should not stick to the next one.
  useEffect(() => {
    setActivityFocus(null);
    setRoutineFocus(null);
  }, [selectedChannelId, selectedBotId]);

  const openBotRoutine = useCallback(
    (routineId: string) => {
      setActivityFocus(null);
      setRoutineFocus({ routineId, seq: nextActivityFocusSeq() });
      setInspectorOpen(true);
    },
    [setInspectorOpen],
  );

  const openOutcomeById = useCallback((outcomeId: string) => {
    setGoalTarget((prev) => ({ id: outcomeId, seq: (prev.seq ?? 0) + 1 }));
    setActiveSection("outcomes");
  }, []);

  const openBotActivity = useCallback(
    (target: { botId: string; runId: string | null }) => {
      // Monotonic for the whole page lifetime (module-level), so "already shown" checks in the
      // run log never see a reset after conversation switches or workspace remounts.
      setRoutineFocus(null);
      setActivityFocus({ ...target, seq: nextActivityFocusSeq() });
      setInspectorOpen(true);
    },
    [setInspectorOpen],
  );

  const rosterItems = useMemo<SidebarRosterItem[]>(() => {
    if (!snapshot) return [];
    const latestByChannel = new Map(snapshot.latestMessages.map((m) => [m.channelId, m]));
    const channelById = new Map(snapshot.channels.map((c) => [c.id, c]));
    const visibleActiveRuns = snapshot.activeRuns.filter(isVisibleActiveRun);
    const activeBotIds = new Set(visibleActiveRuns.map((r) => r.botId));
    const activeChannelIds = new Set(
      visibleActiveRuns.filter((r) => r.channelId).map((r) => r.channelId as string),
    );

    const items: SidebarRosterItem[] = [];

    snapshot.bots.forEach((bot, idx) => {
      const channelId = resolveBotDirectChannelId(bot, snapshot);
      const chan = channelById.get(channelId);
      const latest = latestByChannel.get(channelId);
      const unread = unreadByChannel[channelId] ?? 0;
      const preview = botRosterPreview(bot, latest?.content, unread);
      items.push({
        id: bot.id,
        kind: "bot",
        channelId,
        bot,
        name: bot.name,
        preview,
        unread,
        muted: Boolean(chan?.notificationsMuted) || bot.notifyLevel === "mute",
        isWorking: bot.status === "running" || activeBotIds.has(bot.id) || activeChannelIds.has(channelId),
        updatedAt: latest?.createdAt ?? chan?.updatedAt ?? bot.updatedAt,
        lastMessageAt: latest?.createdAt ?? null,
        avatarIndex: idx,
      });
    });

    snapshot.channels
      .filter((c) => c.kind === "group" && !c.hiddenFromSidebar)
      .forEach((chan, idx) => {
        const latest = latestByChannel.get(chan.id);
        const preview = formatMessagePreview(latest?.content) || chan.description || "";
        items.push({
          id: chan.id,
          kind: "group",
          channelId: chan.id,
          name: chan.name || chan.id,
          preview,
          unread: unreadByChannel[chan.id] ?? 0,
          muted: Boolean(chan.notificationsMuted),
          isWorking: activeChannelIds.has(chan.id),
          updatedAt: latest?.createdAt ?? chan.updatedAt,
          lastMessageAt: latest?.createdAt ?? null,
          avatarIndex: snapshot.bots.length + idx,
        });
      });

    if (isEnterprise) {
      participatingProjects.forEach((proj, idx) => {
        const localCid = proj.localChannelId;
        const latest = localCid ? latestByChannel.get(localCid) : undefined;
        const localUnread = localCid ? (unreadByChannel[localCid] ?? 0) : 0;
        const preview = formatMessagePreview(latest?.content) || proj.description || "";
        items.push({
          id: `project:${proj.projectId}`,
          kind: "project",
          channelId: localCid ?? proj.chatChannelId ?? proj.projectId,
          project: proj,
          name: proj.name,
          preview,
          unread: Math.max(proj.unreadCount, localUnread),
          muted: false,
          isWorking: localCid ? activeChannelIds.has(localCid) : false,
          updatedAt: latest?.createdAt ?? proj.updatedAt ?? "",
          lastMessageAt: latest?.createdAt ?? proj.updatedAt ?? null,
          avatarIndex: snapshot.bots.length + idx,
        });
      });
    }

    return items.sort(
      (a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.id.localeCompare(b.id),
    );
  }, [snapshot, unreadByChannel, isEnterprise, participatingProjects]);

  // Use the roster before pinning or filtering so each unmuted conversation counts once.
  const trayUnread = rosterItems.reduce((sum, item) => sum + (item.muted ? 0 : item.unread), 0);
  useEffect(() => {
    if (desktopHost) void bridge.setTrayUnreadCount?.(trayUnread).catch(() => {});
  }, [bridge, desktopHost, trayUnread]);

  useEffect(() => () => {
    if (desktopHost) void bridge.setTrayUnreadCount?.(0).catch(() => {});
  }, [bridge, desktopHost]);

  const pinnedSet = useMemo(() => new Set(pinnedIds), [pinnedIds]);
  const pinnedRosterItems = useMemo(() => {
    const byId = new Map(rosterItems.map((item) => [item.id, item]));
    return pinnedIds
      .map((id) => byId.get(id))
      .filter((item): item is SidebarRosterItem => Boolean(item));
  }, [rosterItems, pinnedIds]);
  const unpinnedRosterItems = useMemo(
    () => rosterItems.filter((item) => !pinnedSet.has(item.id)),
    [rosterItems, pinnedSet],
  );
  const sectionGroups = useMemo(
    () =>
      sidebarSections.map((section) => ({
        section,
        items: unpinnedRosterItems.filter((item) => sectionByChannel[item.id] === section.id),
      })),
    [sidebarSections, unpinnedRosterItems, sectionByChannel],
  );
  const ungroupedRosterItems = useMemo(() => {
    const sectionIds = new Set(sidebarSections.map((section) => section.id));
    return unpinnedRosterItems.filter((item) => {
      const sectionId = sectionByChannel[item.id];
      return !sectionId || !sectionIds.has(sectionId);
    });
  }, [sidebarSections, unpinnedRosterItems, sectionByChannel]);

  const renderRosterRow = (item: SidebarRosterItem) => {
    const selected =
      activeSection === "chat" &&
      (item.kind === "project"
        ? selectedProject?.projectId === item.project?.projectId
        : selectedProject === null &&
          (item.kind === "bot"
            ? selectedBot?.id === item.bot?.id
            : selectedChannelId === item.channelId));
    const initial = item.name.trim().slice(0, 1).toUpperCase() || "B";
    const showUnread = item.unread > 0 && !item.muted;
    const rosterTime = formatRosterTime(item.lastMessageAt, locale);
    return (
      <div
        key={item.id}
        className="group relative"
        onContextMenu={(e) => handleRowContextMenu(e, item.id)}
      >
        <button
          type="button"
          data-selected={selected ? "true" : undefined}
          data-roster-kind={item.kind}
          data-testid={
            item.kind === "project" && item.project
              ? `project-chat-item-${item.project.projectId}`
              : undefined
          }
          onClick={() => handleSelectRosterItem(item)}
          className="bs-bot-row bs-touch-target"
        >
          <span className="relative inline-flex shrink-0">
            <span
              className={`w-9 h-9 overflow-hidden inline-flex items-center justify-center ${
                item.kind === "project" ? "rounded-[10px]" : "rounded-full"
              }`}
            >
              {item.kind === "project" ? (
                <ProjectAvatar />
              ) : item.bot ? (
                <BotAvatar
                  icon={item.bot.icon}
                  color={item.bot.color}
                  avatarUrl={item.bot.avatarUrl}
                  fallbackName={item.bot.name}
                  size={36}
                >
                  <span
                    className="w-9 h-9 rounded-full inline-flex items-center justify-center text-[13px] font-semibold"
                    style={{
                      background: AVATAR_TONES[item.avatarIndex % AVATAR_TONES.length],
                      color: "var(--avatar-fg)",
                      boxShadow: "var(--avatar-rim)",
                    }}
                  >
                    {initial}
                  </span>
                </BotAvatar>
              ) : (
                <GroupAvatar index={item.avatarIndex} />
              )}
            </span>
            {item.isWorking && <span className="bs-working-dot" data-size="md" />}
            {item.bot?.isPrimary && !showUnread && (
              <PrimaryBotCrownBadge size="md" title={t("primaryBotBadge")} />
            )}
            {showUnread && (
              <span className="bs-avatar-unread" data-size="md">
                <CountBadge count={item.unread} tone="danger" size="sm" />
              </span>
            )}
          </span>

          <div className="min-w-0 flex-1">
            <div className="flex items-center justify-between gap-1.5">
              <span className="flex items-center gap-1.5 min-w-0">
                <span
                  className={`text-[13.5px] leading-[18px] font-medium truncate ${
                    selected ? "text-[var(--accent-text)]" : "text-[var(--text-primary)]"
                  }`}
                >
                  {item.name}
                </span>
                {item.kind === "group" && (
                  <Badge tone="neutral" size="sm">
                    {t("groupTag")}
                  </Badge>
                )}
                {item.kind === "project" && (
                  <Badge tone="enterprise" size="sm">
                    {entTranslate(locale, "projectTag")}
                  </Badge>
                )}
                {item.kind === "project" && item.project?.status === "ARCHIVED" && (
                  <Badge tone="neutral" size="sm">
                    {entTranslate(locale, "projectArchivedTag")}
                  </Badge>
                )}
              </span>
              <span className="bs-roster-meta">
                {item.muted && (
                  <BellOff
                    className="w-3.5 h-3.5 shrink-0 text-[var(--text-tertiary)]"
                    strokeWidth={1.75}
                  />
                )}
                {rosterTime && (
                  <time className="bs-roster-time" dateTime={item.lastMessageAt ?? undefined}>
                    {rosterTime}
                  </time>
                )}
              </span>
            </div>
            {item.preview && (
              <div className="mt-0.5 text-[12.5px] leading-[17px] text-[var(--text-tertiary)] truncate group-hover:pr-6 group-focus-within:pr-6">
                {item.preview}
              </div>
            )}
          </div>

        </button>
        <button
          type="button"
          aria-label={t("pinBot")}
          title={t("pinBot")}
          onClick={(e) => {
            e.stopPropagation();
            togglePinItem(item.id);
          }}
          className="absolute right-1.5 top-1/2 -translate-y-1/2 w-6 h-6 rounded-md inline-flex items-center justify-center text-[var(--text-tertiary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-surface-active)] opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity cursor-pointer"
        >
          <Pin className="w-3.5 h-3.5" strokeWidth={1.75} />
        </button>
      </div>
    );
  };

  const closeSidebarOnMobile = () => {
    if (typeof window !== "undefined" && window.matchMedia?.("(max-width: 767px)")?.matches) {
      setSidebarCollapsed(true);
    }
  };

  const handleSelectRosterItem = (item: SidebarRosterItem) => {
    if (item.kind === "project" && item.project) {
      setSelectedProjectId(item.project.projectId);
      setActiveSection("chat");
      closeSidebarOnMobile();
      return;
    }
    setSelectedProjectId(null);
    if (item.kind === "bot" && item.bot) {
      selectBot(item.bot.id);
    } else {
      selectChannel(item.channelId);
    }
    closeSidebarOnMobile();
  };

  const handleRowContextMenu = (e: MouseEvent, itemId: string) => {
    e.preventDefault();
    setContextMenu({ itemId, x: e.clientX, y: e.clientY });
  };

  const handleCreateBotSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = newBotName.trim();
    if (!trimmed || !api || creatingBot) return;
    setCreatingBot(true);
    setCreateBotError(null);
    try {
      const look = robotLook(trimmed);
      const res = await api.createBot({
        name: trimmed,
        title: newBotTitle.trim() || undefined,
        icon: look.icon,
        color: look.color,
      });
      await refreshSnapshot();
      selectBot(res.bot.id);
      setNewBotName("");
      setNewBotTitle("");
      setCreateBotOpen(false);
    } catch (err) {
      setCreateBotError(err instanceof Error ? err.message : t("error"));
    } finally {
      setCreatingBot(false);
    }
  };

  const handleClearBotHistoryConfirm = async () => {
    if (!clearBotTarget || !api?.clearBotHistory || clearingBot) return;
    setClearingBot(true);
    setClearBotError(null);
    const targetBot = clearBotTarget;
    try {
      const res = await api.clearBotHistory(targetBot.id);
      const clearedChannelId =
        res.channelId ?? resolveBotDirectChannelId(targetBot, snapshot);
      if (clearedChannelId) {
        markChannelCleared(clearedChannelId);
      }
      await refreshSnapshot();
      setClearBotTarget(null);
    } catch (err) {
      setClearBotError(err instanceof Error ? err.message : t("error"));
    } finally {
      setClearingBot(false);
    }
  };

  const handleDeleteBotConfirm = async () => {
    if (!deleteBotTarget || deleteBotTarget.isPrimary || !api?.deleteBot || deletingBot) return;
    setDeletingBot(true);
    setDeleteBotError(null);
    const targetId = deleteBotTarget.id;
    try {
      await api.deleteBot(targetId, { confirm: true });
      if (pinnedSet.has(targetId)) {
        togglePinItem(targetId);
      }
      if (sectionByChannel[targetId]) {
        sidebarLayout.moveToSection(targetId, null);
      }
      const nextBot = snapshot?.bots.find((b) => b.id !== targetId) ?? null;
      await refreshSnapshot();
      setLibraryRefreshSeq((n) => n + 1);
      if (selectedBot?.id === targetId && nextBot) {
        selectBot(nextBot.id);
      }
      setDeleteBotTarget(null);
    } catch (err) {
      setDeleteBotError(err instanceof Error ? err.message : t("error"));
    } finally {
      setDeletingBot(false);
    }
  };

  const requestDisbandGroup = (target: { id: string; name: string }) => {
    setDisbandGroupError(null);
    setDisbandGroupTarget(target);
  };

  const handleDisbandGroupConfirm = async () => {
    if (!disbandGroupTarget || !api?.deleteGroup || disbandingGroup) return;
    setDisbandingGroup(true);
    setDisbandGroupError(null);
    const targetId = disbandGroupTarget.id;
    try {
      await api.deleteGroup(targetId);
      if (pinnedSet.has(targetId)) {
        togglePinItem(targetId);
      }
      if (sectionByChannel[targetId]) {
        sidebarLayout.moveToSection(targetId, null);
      }
      const wasSelected = selectedChannelId === targetId;
      await refreshSnapshot();
      setLibraryRefreshSeq((n) => n + 1);
      if (wasSelected) {
        const fallbackBot =
          snapshot?.bots.find((b) => b.isPrimary) ?? snapshot?.bots[0] ?? null;
        if (fallbackBot) selectBot(fallbackBot.id);
      }
      setDisbandGroupTarget(null);
    } catch (err) {
      setDisbandGroupError(err instanceof Error ? err.message : t("error"));
    } finally {
      setDisbandingGroup(false);
    }
  };

  const newBotPreviewLook = useMemo(
    () => robotLook(newBotName.trim() || t("appName")),
    [newBotName, locale],
  );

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
    const handleRoute = (route: DeepLinkRouteEvent) => {
      if (route.route === "settings") {
        setDeepLinkSettingsTab(resolveDeepLinkTab(route.section));
        setDeepLinkSettingsPanel(resolveDeepLinkPanel(route.section, route.panel));
        setSettingsOpen(true);
      } else if (route.route === "chat") {
        if (route.channelId) selectChannel(route.channelId);
        setActiveSection("chat");
      } else if (route.route === "outcomes") {
        setGoalTarget({id:route.outcomeId});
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
      if (matchesShortcutBinding(event, b.quickCapture)) {
        event.preventDefault();
        setCaptureOpen(true);
      } else if (matchesShortcutBinding(event, b.globalSearch)) {
        event.preventDefault();
        setSearchOpen(true);
      } else if (matchesShortcutBinding(event, b.toggleSidebar)) {
        event.preventDefault();
        setSidebarCollapsed((prev) => !prev);
      } else if (matchesShortcutBinding(event, b.openSettings)) {
        event.preventDefault();
        setSettingsOpen((prev) => !prev);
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
        setDictationSignal((n) => n + 1);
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

  const sectionTitles: Record<WorkspaceNavSection, string> = {
    chat: t("navChat"),
    outcomes: t("navOutcomes"),
    routines: t("navRoutines"),
    plugins: t("navPlugins"),
    settings: t("navSettings"),
  };

  // Pull the latest profile (name/avatar may have been changed from another client).
  const profileUserId = session?.user?.id;
  useEffect(() => {
    if (isEnterprise || !profileUserId || session?.mode !== "live" || !api?.getProfile) return;
    let active = true;
    void api
      .getProfile()
      .then((p) => {
        if (active) updateSessionUser({ displayName: p.displayName, avatarUrl: p.avatarUrl });
      })
      .catch(() => {});
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, isEnterprise, profileUserId, session?.mode]);

  const activeEnterpriseBranding =
    isEnterprise && session?.branding?.enabled ? session.branding : null;
  const accountDisplayName = isEnterprise
    ? activeEnterpriseBranding?.identity.brandName.trim() ||
      snapshot?.spaceContext.enterpriseName ||
      session?.enterpriseName ||
      t("enterpriseSpace")
    : session?.user?.displayName || session?.user?.username || t("personalSpace");

  const [personalSpaceName] = usePersonalSpaceName(session?.serverUrl);
  const accountSubtitle = enterprisePaused
    ? t("disconnected")
    : `${isEnterprise ? t("enterpriseShort") : personalSpaceName || t("personalShort")}${session?.mode === "demo" ? ` · ${t("demoBadge")}` : ""}`;

  const searchShortcutHint = formatBindingForDisplay(shortcuts.bindings.globalSearch);

  const projectInspectorTarget =
    selectedProject && enterpriseClient
      ? { kind: "project" as const, project: selectedProject }
      : null;
  const chat: InspectorTarget | null = selectedProject ? null : (group ?? selectedBot);
  const inspector = projectInspectorTarget ? null : (group ?? activityBot);
  const hasInspectorTarget = projectInspectorTarget !== null || inspector !== null;
  useChatColumnWidthLock(
    mainCanvasRef,
    !sidebarCollapsed,
    sidebarDocked,
    inspectorOpen && hasInspectorTarget,
    activeSection === "chat" && !inspectorFloating,
  );
  const inspectorBody = projectInspectorTarget && enterpriseClient ? (
    <ProjectInspector
      key={projectInspectorTarget.project.projectId}
      project={projectInspectorTarget.project}
      client={enterpriseClient}
      bots={snapshot?.bots ?? []}
      locale={locale}
      paused={enterprisePaused}
      currentUserId={session?.user?.id ?? null}
      knowledgeRefreshSeq={
        (projectKnowledgeEventSeqByProject[projectInspectorTarget.project.projectId] ?? 0) +
        (projectKnowledgeLocalSeqByProject[projectInspectorTarget.project.projectId] ?? 0)
      }
      scheduleRefreshSeq={projectScheduleEventSeq + reconnectSeq}
      enterpriseRefreshSeq={enterprisePanelRefresh}
      onOpenProjectSpaces={(pid) => {
        setEnterpriseCenterFocusProjectId(pid);
        setEnterpriseCenterPanel("projects");
        setEnterpriseCenterOpen(true);
      }}
      onSelectBot={(botId) => {
        setSelectedProjectId(null);
        selectBot(botId);
        setActiveSection("chat");
      }}
      onInsertMention={(target, token) => {
        projectChatRef.current?.insertMention(target, token);
      }}
      onPreviewDocument={setPreviewDoc}
      onRefreshChat={() => {
        projectChatRef.current?.refresh();
      }}
      onChanged={() => {
        reloadEnterpriseProjects();
        void refreshSnapshot();
      }}
      onClose={() => {
        setInspectorOpen(false);
      }}
    />
  ) : inspector ? (
    <BotInspector
      api={api}
      key={inspector.id}
      target={inspector}
      bots={snapshot?.bots ?? []}
      locale={locale}
      isEnterprise={isEnterprise}
      enterprisePaused={enterprisePaused}
      focusRunId={activityFocus?.runId ?? null}
      focusSeq={activityFocus?.seq ?? 0}
      focusRoutineId={routineFocus?.routineId ?? null}
      focusRoutineSeq={routineFocus?.seq ?? 0}
      libraryRefreshSeq={libraryRefreshSeq + (group ? channelEventSeq[group.id] ?? 0 : 0)}
      routinesRefreshSeq={routineEventSeq}
      onPreviewDocument={setPreviewDoc}
      onSelectBot={(botId) => {
        selectBot(botId);
        setActiveSection("chat");
      }}
      onDeleteBot={(b) => setDeleteBotTarget(b)}
      onDisbandGroup={api?.deleteGroup ? requestDisbandGroup : undefined}
      onWorkspaceChanged={() => void refreshSnapshot()}
      onClose={() => {
        setRoutineFocus(null);
        setInspectorOpen(false);
      }}
    />
  ) : null;

  return (
    <TooltipProvider>
    <DocumentJobProvider
      key={session?.authScope ?? "default"}
      scope={!isEnterprise && !isHostedWeb ? session?.authScope : undefined}
      api={api}
      bridge={bridge}
      channelEvents={channelEventSeq}
    >
    <DurableSendProvider
      scope={session?.authScope ?? "default"}
      api={api}
      bridge={bridge}
      clearedChannelSeq={clearedChannelSeq}
    >
    <DesktopOverlayBridge
      locale={locale}
      appearance={appearance}
      accent={accent}
      enterprisePaused={enterprisePaused}
    />
    <div
      data-testid="workspace-viewport"
      className="bs-app-viewport bs-workspace-viewport w-full flex overflow-hidden relative"
    >
      {/* Sidebar toggle button anchored right next to macOS traffic lights (on --bs-titlebar-center) */}
      <div
        data-desktop-host={desktopHost ? "true" : undefined}
        data-floating={!sidebarPresence.shown && activeSection === "chat" ? "true" : undefined}
        className={`bs-sidebar-toggle-anchor ${
          !sidebarPresence.shown && activeSection === "chat" ? "bs-glass-capsule" : ""
        }`}
      >
        <Tooltip content={sidebarCollapsed ? t("expandSidebar") : t("collapseSidebar")}>
          <IconButton
            label={sidebarCollapsed ? t("expandSidebar") : t("collapseSidebar")}
            size="sm"
            pill={!sidebarPresence.shown && activeSection === "chat"}
            nativeTitle={false}
            onClick={() => setSidebarCollapsed((prev) => !prev)}
          >
            <PanelLeft strokeWidth={1.75} />
          </IconButton>
        </Tooltip>
      </div>

      {/* Mobile backdrop for slide-over sidebar drawer (< 768px) */}
      {sidebarPresence.mounted && (
        <button
          type="button"
          data-testid="mobile-sidebar-backdrop"
          data-state={sidebarPresence.shown ? "open" : "closed"}
          aria-label={t("mobileDrawerClose")}
          onClick={() => setSidebarCollapsed(true)}
          className="bs-sidebar-backdrop md:hidden fixed inset-0 z-[var(--z-backdrop)] bg-[var(--bg-scrim)] backdrop-blur-[2px] border-0 p-0 cursor-default"
        />
      )}

      {/* Left Liquid Glass Sidebar (docked on >= 768px, slide-over drawer on < 768px) */}
      {sidebarPresence.mounted && (
        <div
          data-state={sidebarPresence.shown ? "open" : "closed"}
          aria-hidden={sidebarCollapsed || undefined}
          className="bs-sidebar-shell"
        >
        <aside
          data-testid="workspace-sidebar"
          data-state={sidebarPresence.shown ? "open" : "closed"}
          className="bs-sidebar-panel relative flex flex-col px-3 pt-[max(6px,env(safe-area-inset-top))] select-none overflow-hidden bg-[var(--bg-window)] md:bg-transparent shadow-2xl md:shadow-none"
        >
          <div className="flex flex-col min-h-0 flex-1">
            {/* macOS traffic-lights + sidebar toggle safe zone + top utility actions (Search / Goals / Add Menu) */}
            <div
              data-tauri-drag-region={desktopHost ? "" : undefined}
              className="h-12 mt-[calc(var(--bs-titlebar-center)-30px)] shrink-0 flex items-center justify-end px-1"
            >
              <div className="flex items-center gap-0.5">
                <Tooltip content={t("searchPlaceholder")} shortcut={searchShortcutHint}>
                  <IconButton
                    label={t("searchPlaceholder")}
                    size="sm"
                    nativeTitle={false}
                    onClick={() => {
                      setSearchOpen(true);
                      closeSidebarOnMobile();
                    }}
                  >
                    <Search strokeWidth={1.75} />
                  </IconButton>
                </Tooltip>
                <Tooltip content={goalHint ? `${t("navOutcomes")} · ${goalHint}` : t("navOutcomes")}>
                  <IconButton
                    label={t("navOutcomes")}
                    aria-description={goalHint}
                    size="sm"
                    nativeTitle={false}
                    aria-current={activeSection === "outcomes" ? "page" : undefined}
                    className={activeSection === "outcomes" ? "relative bg-[var(--bg-surface-active)] text-[var(--text-primary)]" : "relative"}
                    onClick={() => {
                      setGoalTarget({});
                      setActiveSection("outcomes");
                      closeSidebarOnMobile();
                    }}
                  >
                    <Target strokeWidth={1.75} />
                    {goalBadge.count > 0 && (
                      <CountBadge
                        count={goalBadge.count}
                        size="sm"
                        className="pointer-events-none absolute -top-0.5 -right-0.5 h-[13px] min-w-[13px] px-[3px] text-[9px]"
                      />
                    )}
                  </IconButton>
                </Tooltip>
                <Tooltip content={t("captureTitle")} shortcut={formatBindingForDisplay(shortcuts.bindings.quickCapture)}>
                  <IconButton
                    ref={addButton}
                    label={t("addMenuLabel")}
                    size="sm"
                    nativeTitle={false}
                    aria-haspopup="dialog"
                    aria-expanded={captureOpen}
                    className={captureOpen ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)]" : undefined}
                    onClick={() => setCaptureOpen(true)}
                  >
                    <Plus strokeWidth={1.75} />
                  </IconButton>
                </Tooltip>
              </div>
            </div>

            {/* Unified scrollable roster (Pinned Grid + 1:1 Bot List) */}
            <nav
              aria-label={t("appName")}
              data-enterprise={isEnterprise ? "true" : undefined}
              className={`bs-sidebar-nav flex-1 min-h-0 overflow-x-hidden overflow-y-auto overscroll-contain flex flex-col pr-0.5 ${
                isEnterprise
                  ? "pb-[calc(103px+env(safe-area-inset-bottom,0px))]"
                  : "pb-[calc(57px+env(safe-area-inset-bottom,0px))]"
              }`}
            >
              {/* Pinned Bots Grid (OutcomeGo-style circular avatars with centered names) */}
              {pinnedRosterItems.length > 0 && (
                <div data-testid="sidebar-pinned-grid" className="bs-pinned-grid">
                  {pinnedRosterItems.map((item) => {
                    const selected =
                      activeSection === "chat" &&
                      (item.kind === "project"
                        ? selectedProject?.projectId === item.project?.projectId
                        : selectedProject === null &&
                          (item.kind === "bot"
                            ? selectedBot?.id === item.bot?.id
                            : selectedChannelId === item.channelId));
                    const initial = item.name.trim().slice(0, 1).toUpperCase() || "B";
                    return (
                      <div
                        key={item.id}
                        className="group relative min-w-0"
                        onContextMenu={(e) => handleRowContextMenu(e, item.id)}
                      >
                        <button
                          type="button"
                          data-selected={selected ? "true" : undefined}
                          data-roster-kind={item.kind}
                          onClick={() => handleSelectRosterItem(item)}
                          className="bs-pinned-tile bs-touch-target"
                        >
                          <span className="relative inline-flex shrink-0">
                            <span
                              className={`w-[52px] h-[52px] overflow-hidden inline-flex items-center justify-center ${
                                item.kind === "project" ? "rounded-[14px]" : "rounded-full"
                              }`}
                            >
                              {item.kind === "project" ? (
                                <ProjectAvatar large />
                              ) : item.bot ? (
                                <BotAvatar
                                  icon={item.bot.icon}
                                  color={item.bot.color}
                                  avatarUrl={item.bot.avatarUrl}
                                  fallbackName={item.bot.name}
                                  size={52}
                                >
                                  <span
                                    className="w-[52px] h-[52px] rounded-full inline-flex items-center justify-center text-[18px] font-semibold"
                                    style={{
                                      background: AVATAR_TONES[item.avatarIndex % AVATAR_TONES.length],
                                      color: "var(--avatar-fg)",
                                      boxShadow: "var(--avatar-rim)",
                                    }}
                                  >
                                    {initial}
                                  </span>
                                </BotAvatar>
                              ) : (
                                <GroupAvatar index={item.avatarIndex} large />
                              )}
                            </span>
                            {item.isWorking && <span className="bs-working-dot" data-size="pin" />}
                            {item.bot?.isPrimary && item.unread === 0 && (
                              <PrimaryBotCrownBadge size="pin" title={t("primaryBotBadge")} />
                            )}
                            {item.unread > 0 && (
                              <span className="bs-avatar-unread" data-size="pin">
                                <CountBadge count={item.unread} tone="danger" size="sm" />
                              </span>
                            )}
                          </span>
                          <span
                            className={`mt-1.5 w-full truncate text-center text-[12px] leading-[16px] font-medium ${
                              selected ? "text-[var(--accent-text)]" : "text-[var(--text-primary)]"
                            }`}
                          >
                            {item.name}
                          </span>
                        </button>
                        <button
                          type="button"
                          aria-label={t("unpinBot")}
                          title={t("unpinBot")}
                          onClick={(e) => {
                            e.stopPropagation();
                            togglePinItem(item.id);
                          }}
                          className="absolute top-1 right-1 w-5 h-5 rounded-md inline-flex items-center justify-center text-[var(--text-tertiary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-surface-active)] opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity cursor-pointer"
                        >
                          <PinOff className="w-3 h-3" strokeWidth={1.75} />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}

              {/* Unified 1:1 Bot Roster (no separate Bot vs Channel headings) */}
              {sectionGroups.map(({ section, items }) => (
                <div
                  key={section.id}
                  data-testid="sidebar-section"
                  data-section-id={section.id}
                  className="pb-1"
                >
                  <div className="group/section relative flex items-center gap-1 px-1.5 pt-2 pb-1">
                    {editingSectionId === section.id ? (
                      <input
                        autoFocus
                        aria-label={t("sectionNamePlaceholder")}
                        placeholder={t("sectionNamePlaceholder")}
                        value={sectionNameDraft}
                        maxLength={48}
                        onChange={(e) => setSectionNameDraft(e.target.value)}
                        onFocus={(e) => e.currentTarget.select()}
                        onBlur={commitSectionName}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") commitSectionName();
                          if (e.key === "Escape") setEditingSectionId(null);
                        }}
                        className="flex-1 min-w-0 h-6 px-1.5 rounded-md text-[12px] font-medium bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)] text-[var(--text-primary)] outline-none"
                      />
                    ) : (
                      <button
                        type="button"
                        aria-expanded={!section.collapsed}
                        onClick={() => sidebarLayout.toggleSectionCollapsed(section.id)}
                        onDoubleClick={() => startEditingSection(section.id, section.name)}
                        className="flex-1 min-w-0 flex items-center gap-1 h-6 rounded-md text-left text-[12px] font-medium text-[var(--text-tertiary)] hover:text-[var(--text-secondary)] cursor-pointer"
                      >
                        {section.collapsed ? (
                          <ChevronRight className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                        ) : (
                          <ChevronDown className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                        )}
                        <span className="truncate">{section.name || t("sectionDefaultName")}</span>
                        <span className="shrink-0 tabular-nums opacity-70">{items.length}</span>
                      </button>
                    )}
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <button
                          type="button"
                          aria-label={t("sectionMoreActions")}
                          title={t("sectionMoreActions")}
                          className="w-6 h-6 shrink-0 rounded-md inline-flex items-center justify-center text-[var(--text-tertiary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-surface-active)] opacity-0 group-hover/section:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100 transition-opacity cursor-pointer"
                        >
                          <MoreHorizontal className="w-3.5 h-3.5" strokeWidth={1.75} />
                        </button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" className="min-w-[148px]">
                        <DropdownMenuItem
                          icon={<Pencil strokeWidth={1.75} />}
                          onSelect={() => startEditingSection(section.id, section.name)}
                        >
                          {t("sectionRename")}
                        </DropdownMenuItem>
                        <DropdownMenuItem
                          icon={<ArrowUp strokeWidth={1.75} />}
                          disabled={sidebarSections[0]?.id === section.id}
                          onSelect={() => sidebarLayout.moveSection(section.id, -1)}
                        >
                          {t("sectionMoveUp")}
                        </DropdownMenuItem>
                        <DropdownMenuItem
                          icon={<ArrowDown strokeWidth={1.75} />}
                          disabled={sidebarSections[sidebarSections.length - 1]?.id === section.id}
                          onSelect={() => sidebarLayout.moveSection(section.id, 1)}
                        >
                          {t("sectionMoveDown")}
                        </DropdownMenuItem>
                        <DropdownMenuSeparator />
                        <DropdownMenuItem
                          danger
                          icon={<Trash2 strokeWidth={1.75} />}
                          onSelect={() => sidebarLayout.deleteSection(section.id)}
                        >
                          {t("sectionDelete")}
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </div>
                  {!section.collapsed && (
                    <div className="space-y-0.5">
                      {items.length > 0 ? (
                        items.map(renderRosterRow)
                      ) : (
                        <div className="px-3 py-1.5 text-[12px] text-[var(--text-tertiary)]">
                          {t("sectionEmpty")}
                        </div>
                      )}
                    </div>
                  )}
                </div>
              ))}

              {/* Ungrouped 1:1 Bot Roster */}
              {ungroupedRosterItems.length > 0 ? (
                <div data-testid="sidebar-bot-list" className="space-y-0.5 pb-2">
                  {sidebarSections.length > 0 && (
                    <div className="px-2.5 pt-2 pb-1 text-[12px] font-medium text-[var(--text-tertiary)]">
                      {t("sectionUngrouped")}
                    </div>
                  )}
                  {ungroupedRosterItems.map(renderRosterRow)}
                </div>
              ) : pinnedRosterItems.length === 0 && sidebarSections.length === 0 ? (
                <div className="px-2.5 py-4 text-caption text-[var(--text-tertiary)]">
                  {loading ? t("loading") : t("emptyBots")}
                </div>
              ) : null}
            </nav>
          </div>

          {/* Floating Bottom Account Bar & Spring-Expanding "Connect apps" Pill */}
          <div
            className="bs-sidebar-footer"
            data-connect-expanded={connectExpanded ? "true" : undefined}
            data-enterprise={isEnterprise ? "true" : undefined}
          >
            <div className="bs-sidebar-footer-blur" aria-hidden="true">
              <span className="bs-sidebar-footer-blur-layer" />
              <span className="bs-sidebar-footer-blur-layer" />
              <span className="bs-sidebar-footer-blur-layer" />
              <span className="bs-sidebar-footer-blur-layer" />
              <span className="bs-sidebar-footer-blur-layer" />
              <span className="bs-sidebar-footer-blur-layer" />
            </div>
            {isEnterprise && (
              <div className="bs-sidebar-footer-enterprise">
                <button
                  type="button"
                  data-testid="sidebar-enterprise-collab"
                  aria-label={
                    enterpriseBadge > 0
                      ? `${entTranslate(locale, "centerTitle")} · ${enterpriseBadge}`
                      : entTranslate(locale, "centerTitle")
                  }
                  aria-pressed={enterpriseCenterOpen}
                  disabled={busy}
                  onClick={() => {
                    setEnterpriseCenterOpen(true);
                    closeSidebarOnMobile();
                  }}
                  className="bs-sidebar-enterprise-btn bs-glass-capsule bs-touch-target"
                >
                  <span className="bs-sidebar-enterprise-icon" aria-hidden="true">
                    <Building2 className="size-[15px]" strokeWidth={1.75} />
                  </span>
                  <span className="bs-sidebar-enterprise-label">
                    {entTranslate(locale, "centerTitle")}
                  </span>
                  {enterpriseBadge > 0 ? (
                    <span
                      data-testid="sidebar-enterprise-badge"
                      className="ml-auto inline-flex shrink-0 items-center"
                    >
                      <CountBadge count={enterpriseBadge} tone="danger" size="sm" />
                    </span>
                  ) : (
                    <ChevronRight
                      className="ml-auto size-3.5 shrink-0 text-[var(--text-tertiary)]"
                      strokeWidth={1.75}
                      aria-hidden="true"
                    />
                  )}
                </button>
              </div>
            )}
            <div className="bs-sidebar-footer-bar">
              <DropdownMenu open={desktopUpdate.menuOpen} onOpenChange={desktopUpdate.onOpenChange}>
                <DropdownMenuTrigger asChild>
                  <button
                    type="button"
                    data-testid="sidebar-account-trigger"
                    aria-label={accountDisplayName}
                    aria-describedby={desktopUpdate.hasUpdate ? desktopUpdateDescriptionId : undefined}
                    data-account-update={desktopUpdate.hasUpdate || undefined}
                    className="bs-sidebar-account-btn bs-glass-capsule bs-touch-target"
                  >
                    <span className="bs-sidebar-account-avatar">
                      <UserAvatar
                        name={accountDisplayName}
                        avatarUrl={isEnterprise ? null : session?.user?.avatarUrl}
                        className="size-full"
                      />
                      <span className="absolute -bottom-0.5 -right-0.5">
                        <StatusDot tone={enterprisePaused ? "danger" : "success"} />
                      </span>
                    </span>
                    <span className="bs-sidebar-account-meta">
                      <span className="text-[12px] leading-[14px] font-medium text-[var(--text-primary)] truncate">
                        {accountDisplayName}
                      </span>
                      <span className="text-[10.5px] leading-[12.5px] text-[var(--text-tertiary)] truncate">
                        {accountSubtitle}
                      </span>
                    </span>
                    <DesktopUpdateBadge
                      snapshot={desktopUpdate.snapshot}
                      locale={locale}
                      descriptionId={desktopUpdateDescriptionId}
                      description={desktopUpdate.description}
                    />
                  </button>
                </DropdownMenuTrigger>
                <DropdownMenuContent
                  align="start"
                  side="top"
                  sideOffset={8}
                  className="w-[264px] max-w-[calc(100vw-16px)]"
                  onCloseAutoFocus={desktopUpdate.onCloseAutoFocus}
                >
                  <DropdownMenuLabel className="mb-1 flex items-center gap-2 rounded-lg bg-surface-subtle">
                    <UserAvatar
                      name={accountDisplayName}
                      avatarUrl={isEnterprise ? null : session?.user?.avatarUrl}
                      className="size-7 shrink-0 bg-surface-active text-[var(--text-primary)]"
                    />
                    <span className="min-w-0">
                      <span className="block truncate text-[13px] text-[var(--text-primary)]">{accountDisplayName}</span>
                      <span className="mt-0.5 block truncate font-normal">{accountSubtitle}</span>
                    </span>
                  </DropdownMenuLabel>
                  {desktopUpdate.hasUpdate && desktopUpdate.snapshot ? (
                    <DesktopUpdateCard
                      snapshot={desktopUpdate.snapshot}
                      locale={locale}
                      startingDownload={desktopUpdate.startingDownload}
                      onUpdate={() => void desktopUpdate.download()}
                    />
                  ) : null}
                  {desktopUpdate.error ? (
                    <p className="px-2 py-1 text-[12px] text-[var(--status-danger-fg)]" role="alert">
                      {desktopUpdate.error}
                    </p>
                  ) : null}
                  <DropdownMenuItem
                    disabled={busy}
                    icon={<Settings strokeWidth={1.75} />}
                    onSelect={() => {
                      setDeepLinkSettingsTab(null);
                      setDeepLinkSettingsPanel(null);
                      setSettingsOpen(true);
                      closeSidebarOnMobile();
                    }}
                  >
                    {t("navSettings")}
                  </DropdownMenuItem>
                  {isEnterprise && (
                    <DropdownMenuItem
                      icon={<FolderKanban strokeWidth={1.75} />}
                      disabled={busy}
                      data-testid="account-menu-project-spaces"
                      onSelect={() => {
                        setEnterpriseCenterFocusProjectId(null);
                        setEnterpriseCenterPanel("projects");
                        setEnterpriseCenterOpen(true);
                        closeSidebarOnMobile();
                      }}
                    >
                      {entTranslate(locale, "navProjects")}
                    </DropdownMenuItem>
                  )}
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
                  <AccountSpaceList
                    locale={locale}
                    onRequestRemove={(target) => {
                      desktopUpdate.onOpenChange(false);
                      setRemoveSpaceTarget(target);
                    }}
                  />
                  {!isHostedWeb && session?.mode === "live" && (
                    <DropdownMenuItem
                      icon={<Server strokeWidth={1.75} />}
                      disabled={busy}
                      onSelect={switchServer}
                    >
                      {t("switchServer")}
                    </DropdownMenuItem>
                  )}
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    disabled={busy}
                    danger
                    icon={<LogOut strokeWidth={1.75} />}
                    onSelect={() => void signOut()}
                  >
                    {t("signOut")}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>

            <button
              type="button"
              data-testid="sidebar-connect-apps"
              data-expanded={connectExpanded ? "true" : undefined}
              aria-label={t("connectAppsBtn")}
              aria-pressed={pluginsOpen}
              onPointerEnter={(e) => {
                if (e.pointerType !== "touch") setConnectHover(true);
              }}
              onPointerLeave={() => setConnectHover(false)}
              onFocus={(e) => {
                setConnectFocus(e.currentTarget.matches(":focus-visible"));
              }}
              onBlur={() => setConnectFocus(false)}
              onClick={() => {
                setPluginsOpen(true);
                closeSidebarOnMobile();
              }}
              className="bs-connect-apps bs-glass-capsule bs-touch-target"
            >
              <span className="bs-connect-glyph" aria-hidden="true">
                <svg
                  width="16.5"
                  height="16.5"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.75"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <rect x="3" y="3" width="7" height="7" rx="1" />
                  <rect x="14" y="3" width="7" height="7" rx="1" />
                  <rect x="3" y="14" width="7" height="7" rx="1" />
                  <path d="M17.5 14v7M14 17.5h7" />
                </svg>
              </span>
              <span className="bs-connect-content" aria-hidden="true">
                <span>{t("connectAppsBtn")}</span>
                <span className="bs-connect-logos">
                  {[calendarLogo, notionLogo, slackLogo].map((logo, index) => (
                    <span
                      key={logo}
                      className="bs-connect-logo"
                      style={{ "--logo-index": index } as CSSProperties}
                    >
                      <span className="bs-connect-logo-face">
                        <img alt="" draggable={false} height="15" src={logo} width="15" />
                      </span>
                    </span>
                  ))}
                </span>
              </span>
            </button>
            </div>
          </div>
        </aside>
        </div>
      )}

      <QuickCapture key={session?.authScope} open={captureOpen} onClose={() => setCaptureOpen(false)}
        api={api} locale={locale} paused={enterprisePaused} bots={snapshot?.bots ?? []}
        anchor={addButton.current}
        onNavigate={(destination) => {
          if (destination === "bot") {
            setCreateBotError(null);
            setCreateBotOpen(true);
          }
          closeSidebarOnMobile();
        }}
        onCreated={({channelId, outcomeId}) => {
          setCaptureSeq(n => n + 1);
          setCaptureSaved(outcomeId ?? null);
          if (outcomeId && activeSection === "outcomes") setGoalTarget({id:outcomeId});
          if (channelId) {
            void refreshSnapshot().then(() => selectChannel(channelId));
          }
          closeSidebarOnMobile();
        }}
      />

      {captureSaved && <button role="status" className="bs-glass-overlay fixed bottom-6 left-1/2 -translate-x-1/2 z-[var(--z-toast)] rounded-full px-4 py-2 text-body-sm"
        onClick={()=>{setGoalTarget({id:captureSaved});setCaptureSaved(null);setActiveSection("outcomes");}}>{t("goalCreated")}</button>}

      {/* Main Borderless Canvas */}
      {activeEnterpriseBranding && (
        <BrandingWatermark
          branding={activeEnterpriseBranding}
          displayName={session?.user?.displayName || session?.user?.username}
          email={session?.user?.username}
          enterpriseName={snapshot?.spaceContext.enterpriseName || session?.enterpriseName}
        />
      )}
      <section
        ref={mainCanvasRef}
        data-sidebar-collapsed={!sidebarPresence.shown ? "true" : "false"}
        className="flex-1 min-w-0 bs-workspace-main flex flex-col relative"
      >
        {activeSection === "chat" ? (
          desktopHost ? (
            <div
              data-tauri-drag-region=""
              aria-hidden="true"
              className="absolute inset-x-0 top-0 h-10 z-[var(--z-sticky)]"
            />
          ) : null
        ) : activeSection === "outcomes" ? null : (
          /* Goal navigation serves as its own draggable header. */
          <header
            data-tauri-drag-region={desktopHost ? "" : undefined}
            data-desktop-host={desktopHost ? "true" : undefined}
            data-sidebar-collapsed={!sidebarPresence.shown ? "true" : "false"}
            className="bs-workspace-header shrink-0 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2 sm:gap-3 overflow-hidden"
          >
            <div className="min-w-0 flex-1">
              <div className="text-h3 text-[var(--text-primary)] truncate">
                {sectionTitles[activeSection] || t("appName")}
              </div>
            </div>

            {(enterprisePaused || transport === "disconnected") && (
              <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
                <Badge tone="danger" dot className="hidden md:inline-flex">
                  {t("disconnected")}
                </Badge>
              </div>
            )}
          </header>
        )}

        {/* Workspace-level Status Banners (Outage / Disconnect / Tray Notice) */}
        {((isEnterprise && enterprisePaused) ||
          (!isEnterprise && session?.mode === "live" && transport === "disconnected" && loadError) ||
          trayNoticeOpen) && (
          <div
            data-testid="workspace-banner-slot"
            data-chat-floating={activeSection === "chat" ? "true" : "false"}
            data-desktop-host={desktopHost ? "true" : undefined}
            data-sidebar-collapsed={!sidebarPresence.shown ? "true" : "false"}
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
        {activeSection === "chat" || activeSection === "settings" || activeSection === "plugins" ? (() => {
          if (selectedProject && enterpriseClient) {
            const localCid = selectedProject.localChannelId;
            return (
              <ProjectChatView
                ref={projectChatRef}
                project={selectedProject}
                client={enterpriseClient}
                authScope={session?.authScope ?? "default"}
                locale={locale}
                paused={enterprisePaused}
                refreshSeq={enterprisePanelRefresh + (localCid ? (channelEventSeq[localCid] ?? 0) : 0)}
                currentUserId={session?.user?.id ?? null}
                inspectorOpen={inspectorOpen}
                onOpenInspector={() => setInspectorOpen(true)}
                onOpenProjectSpaces={(pid) => {
                  setEnterpriseCenterFocusProjectId(pid);
                  setEnterpriseCenterPanel("projects");
                  setEnterpriseCenterOpen(true);
                }}
                onDeliverySavedToKnowledge={() => {
                  const pid = selectedProject.projectId;
                  setProjectKnowledgeLocalSeqByProject((prev) => ({
                    ...prev,
                    [pid]: (prev[pid] ?? 0) + 1,
                  }));
                }}
                onChanged={() => {
                  reloadEnterpriseProjects();
                  void refreshSnapshot();
                }}
                onMarkRead={handleMarkProjectChatRead}
              />
            );
          }

          const botSideChats = selectedBot ? (sideChatsByBot[selectedBot.id] ?? []) : [];
          const botTasks = selectedBot ? (botTasksByBot[selectedBot.id] ?? []) : [];
          const activeSideChatId = selectedBot ? (activeSideChatByBot[selectedBot.id] ?? null) : null;
          const activeSideChat = activeSideChatId
            ? botSideChats.find((sc) => sc.channelId === activeSideChatId) ?? null
            : null;
          const dmChannelId = selectedBot
            ? resolveBotDirectChannelId(selectedBot, snapshot)
            : null;
          const primaryChannelId = selectedBot
            ? dmChannelId
            : (selectedChannelId ?? selectedChannel?.id ?? null);
          const resolvedPrimaryKind =
            snapshot?.channels.find((c) => c.id === primaryChannelId)?.kind ??
            (selectedBot && primaryChannelId === dmChannelId ? "bot_dm" : null);

          const runningSideChatIds = new Set<string>(
            (snapshot?.activeRuns ?? [])
              .filter(isVisibleActiveRun)
              .map((run) => run.channelId)
              .filter((cid): cid is string => Boolean(cid)),
          );

          const buildSessionBar = (currentCid: string | null) =>
            selectedBot && resolvedPrimaryKind !== "group" ? (
              <ComposerSessionBar
                botId={selectedBot.id}
                activeChannelId={currentCid}
                primaryDmChannelId={dmChannelId}
                sideChats={botSideChats}
                tasks={botTasks}
                runningSideChatIds={runningSideChatIds}
                sideChatsUnsupported={sideChatsUnsupported}
                parallelTasksUnsupported={parallelTasksUnsupported}
                locale={locale}
                onSelectPrimaryDm={() => {
                  setFocusedTaskId(null);
                  returnToPrimaryDm(selectedBot.id);
                }}
                onSelectSideChat={(cid) => {
                  setFocusedTaskId(null);
                  openSideChat(selectedBot.id, cid);
                }}
                onSelectTask={(tid) => {
                  setFocusedTaskId(tid);
                }}
                onDeleteTask={async (tid) => {
                  if (focusedTaskId === tid) setFocusedTaskId(null);
                  await deleteBotTask(selectedBot.id, tid);
                }}
                onClearFinishedTasks={async () => {
                  if (
                    focusedTaskId &&
                    botTasks.some(
                      (t) =>
                        t.id === focusedTaskId &&
                        (t.status === "completed" ||
                          t.status === "failed" ||
                          t.status === "cancelled"),
                    )
                  ) {
                    setFocusedTaskId(null);
                  }
                  await clearFinishedBotTasks(selectedBot.id);
                }}
                onRenameSideChat={async (cid, name) => {
                  await renameSideChat(selectedBot.id, cid, name);
                }}
                onCloseSideChat={async (cid) => {
                  await closeSideChat(selectedBot.id, cid);
                }}
                onDeleteSideChat={async (cid) => {
                  await deleteSideChat(selectedBot.id, cid);
                }}
              />
            ) : undefined;

          const handleStartSideChatFromMessage =
            selectedBot && !sideChatsUnsupported && resolvedPrimaryKind !== "group"
              ? async (msg: import("../lib/types").ChatMessage) => {
                  const cleanSnippet = msg.content
                    .replace(/```[\s\S]*?```/g, " ")
                    .replace(/[#>*`_~\[\]()]/g, " ")
                    .replace(/\s+/g, " ")
                    .trim();
                  const derivedTitle = cleanSnippet
                    ? cleanSnippet.length > 18
                      ? `${cleanSnippet.slice(0, 18)}…`
                      : cleanSnippet
                    : undefined;
                  const quotedReply = toChatDraftReply({
                    ...msg,
                    senderName:
                      msg.senderName?.trim() ||
                      (msg.senderKind === "bot" ? selectedBot.name : ""),
                  });
                  await createSideChat(selectedBot.id, {
                    ...(derivedTitle ? { name: derivedTitle } : {}),
                    quotedReply,
                  });
                }
              : undefined;

          const renderChatPane = (opts: {
            cid: string | null;
            title: string;
            kind: string | null;
            showSessionBar: boolean;
          }) => (
            <ChatView
              api={api}
              bridge={bridge}
              authScope={session?.authScope ?? "default"}
              channelId={opts.cid}
              unread={
                activeSection === "chat" && !settingsOpen && !pluginsOpen && !searchOpen && !previewDoc
                  ? serverUnread?.[opts.cid ?? ""]
                  : undefined
              }
              onChannelRead={refreshUnread}
              channelTitle={opts.title}
              channelKind={opts.kind}
              defaultBotId={selectedBot?.id ?? null}
              bots={snapshot?.bots ?? []}
              locale={locale}
              enterprisePaused={enterprisePaused}
              isEnterprise={isEnterprise}
              workspaceLoading={!snapshot && (loading || (Boolean(api) && !loadError))}
              refreshSeq={
                (opts.cid ? (channelEventSeq[opts.cid] ?? 0) : 0) +
                reconnectSeq +
                featureSettingsSeq
              }
              stopBranchSignal={stopBranchSignal}
              dictationSignal={dictationSignal}
              fnDictation={fnDictation}
              queuedPrompt={opts.kind === "bot_side_chat" || (queuedPrompt?.botId &&
                (queuedPrompt.botId !== selectedBot?.id || opts.kind !== "bot_dm" || !isEnterprise)) ? null : queuedPrompt}
              onPromptConsumed={consumePrompt}
              onOpenActivity={openBotActivity}
              onOpenRoutine={selectedBot ? openBotRoutine : undefined}
              onOpenOutcome={openOutcomeById}
              onActivityRunsChange={reconcileChannelActiveRuns}
              onOpenStoragePlugins={() => {
                setPluginsInitialView("category:storage");
                setPluginsOpen(true);
              }}
              storageRefreshSeq={storageComposerRefreshSeq}
              onPreviewAttachment={setPreviewDoc}
              aboveComposerBar={opts.showSessionBar ? buildSessionBar(opts.cid) : undefined}
              onStartSideChatFromMessage={handleStartSideChatFromMessage}
              renderRichContent={(content, compact, options) => (
                <RichMarkdown
                  content={content}
                  locale={locale}
                  appearance={appearance}
                  compact={compact}
                  api={api}
                  bridge={bridge}
                  onPreviewAttachment={setPreviewDoc}
                  richBlocks={options?.richBlocks ?? false}
                  streaming={options?.streaming ?? false}
                />
              )}
              renderPresentation={(presentation) => (
                <ChunkErrorBoundary locale={locale} compact>
                  <Suspense fallback={null}>
                    <LazyPresentationView presentation={presentation} locale={locale} />
                  </Suspense>
                </ChunkErrorBoundary>
              )}
            />
          );

          const renderFloatingBotPill = () =>
            activeSection === "chat" && chat && !inspectorOpen ? (
              <button
                type="button"
                data-testid="chat-bot-pill"
                aria-label={chat.name}
                aria-expanded={inspectorOpen}
                onClick={() => setInspectorOpen(true)}
                onContextMenu={(e) => {
                  const matched =
                    chat.kind === "group"
                      ? rosterItems.find((item) => item.channelId === chat.id)
                      : rosterItems.find(
                          (item) => item.kind === "bot" && item.bot?.id === chat.id,
                        );
                  if (matched) {
                    handleRowContextMenu(e, matched.id);
                  }
                }}
                className="bs-chat-bot-pill bs-glass-capsule"
              >
                <span className="w-[30px] h-[30px] rounded-full overflow-hidden shrink-0 inline-flex">
                  {chat.kind === "group" ? (
                    <GroupAvatar
                      index={rosterItems.find((item) => item.channelId === chat.id)?.avatarIndex ?? 0}
                    />
                  ) : (
                    <BotAvatar
                      icon={chat.icon}
                      color={chat.color}
                      avatarUrl={chat.avatarUrl}
                      fallbackName={chat.name}
                      size={30}
                    />
                  )}
                </span>
                <span className="min-w-0 text-body-sm font-medium text-[var(--text-primary)] truncate">
                  {chat.name}
                </span>
              </button>
            ) : null;

          const renderSideChatHeader = (sc: NonNullable<typeof activeSideChat>) => (
            <div
              data-testid="side-chat-pane-header"
              data-desktop-host={desktopHost ? "true" : undefined}
              data-sidebar-collapsed={!sidebarPresence.shown ? "true" : "false"}
              className="bs-side-chat-header"
            >
              {!isWideViewport && selectedBot && (
                <button
                  type="button"
                  onClick={() => returnToPrimaryDm(selectedBot.id)}
                  data-testid="side-chat-return-primary-btn"
                  className="bs-side-chat-back-pill bs-glass-capsule"
                >
                  <ArrowLeft size={14} strokeWidth={1.9} />
                  <span>{t("sideChatReturnPrimary")}</span>
                </button>
              )}

              <div
                className="bs-side-chat-title-pill bs-glass-capsule"
                title={t("sideChatHeaderHint")}
              >
                <span className="bs-side-chat-title-badge" aria-hidden="true">
                  <MessageSquare size={13} strokeWidth={1.9} />
                </span>
                <span className="min-w-0 truncate text-body-sm font-medium text-[var(--text-primary)]">
                  {sc.name}
                </span>
              </div>

              {selectedBot && (
                <div className="bs-side-chat-actions-pill bs-glass-capsule">
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <button
                        type="button"
                        aria-label={sc.name}
                        title={sc.name}
                        data-testid="side-chat-pane-menu-btn"
                        className="bs-side-chat-action-btn"
                      >
                        <MoreHorizontal size={15} strokeWidth={1.85} />
                      </button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end" sideOffset={8}>
                      <DropdownMenuItem
                        icon={<Pencil size={14} />}
                        onSelect={() => {
                          setSideChatRenameTarget({
                            botId: selectedBot.id,
                            channelId: sc.channelId,
                            name: sc.name,
                          });
                          setSideChatRenameValue(sc.name);
                        }}
                      >
                        {t("sideChatRename")}
                      </DropdownMenuItem>
                      <DropdownMenuItem
                        icon={<X size={14} />}
                        onSelect={() => void closeSideChat(selectedBot.id, sc.channelId)}
                      >
                        {t("sideChatClose")}
                      </DropdownMenuItem>
                      <DropdownMenuSeparator />
                      <DropdownMenuItem
                        danger
                        icon={<Trash2 size={14} />}
                        onSelect={() =>
                          setSideChatDeleteTarget({
                            botId: selectedBot.id,
                            channelId: sc.channelId,
                          })
                        }
                      >
                        {t("sideChatDelete")}
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>

                  <span className="h-3.5 w-px bg-[var(--border-hairline)]" aria-hidden="true" />

                  <button
                    type="button"
                    aria-label={t("sideChatClose")}
                    title={t("sideChatClose")}
                    onClick={() => void closeSideChat(selectedBot.id, sc.channelId)}
                    data-testid="side-chat-pane-close-btn"
                    className="bs-side-chat-action-btn"
                  >
                    <X size={15} strokeWidth={1.85} />
                  </button>
                </div>
              )}
            </div>
          );

          const focusedTaskSummary =
            selectedBot && focusedTaskId
              ? botTasks.find((item) => item.id === focusedTaskId) ?? null
              : null;

          const renderTaskPane = (showBar: boolean) =>
            selectedBot && focusedTaskId ? (
              <TaskConversationPane
                api={api}
                authScope={session?.authScope ?? "default"}
                bot={selectedBot}
                taskId={focusedTaskId}
                taskSummary={focusedTaskSummary}
                locale={locale}
                isWideViewport={isWideViewport}
                desktopHost={Boolean(desktopHost)}
                sidebarCollapsed={!sidebarPresence.shown}
                refreshSeq={taskEventSeq + reconnectSeq}
                aboveComposerBar={showBar ? buildSessionBar(primaryChannelId) : undefined}
                onClose={() => setFocusedTaskId(null)}
                onReturnPrimary={() => {
                  setFocusedTaskId(null);
                  returnToPrimaryDm(selectedBot.id);
                }}
                onDelete={async () => {
                  const tid = focusedTaskId;
                  setFocusedTaskId(null);
                  if (tid) await deleteBotTask(selectedBot.id, tid);
                }}
                onTaskMutated={() => void refreshBotTasks(selectedBot.id)}
                onJumpToOrigin={(cid, kind) => {
                  setFocusedTaskId(null);
                  if (kind === "bot_side_chat") {
                    openSideChat(selectedBot.id, cid);
                  } else {
                    returnToPrimaryDm(selectedBot.id);
                  }
                }}
                renderRichContent={(content, compact, options) => (
                  <RichMarkdown
                    content={content}
                    locale={locale}
                    appearance={appearance}
                    compact={compact}
                    api={api}
                    bridge={bridge}
                    onPreviewAttachment={setPreviewDoc}
                    richBlocks={options?.richBlocks ?? false}
                    streaming={options?.streaming ?? false}
                  />
                )}
              />
            ) : null;

          const hasTaskPane = Boolean(selectedBot && focusedTaskId);
          const hasSideChatPane = Boolean(!hasTaskPane && selectedBot && activeSideChat);
          const hasAnyRightPane = hasTaskPane || hasSideChatPane;
          const hidePrimaryOnNarrow = hasAnyRightPane && !isWideViewport;

          // Keep one stable flex skeleton mounted regardless of whether a right pane is open,
          // so the primary ChatView NEVER unmounts/remounts or flashes layout on open/close.
          return (
            <div
              className="flex flex-1 min-h-0 min-w-0 divide-x divide-[var(--border-hairline)]"
              data-testid={
                hasTaskPane && isWideViewport
                  ? "chat-split-task-layout"
                  : hasSideChatPane && isWideViewport
                    ? "chat-split-side-chat-layout"
                    : undefined
              }
            >
              <div
                className={
                  hidePrimaryOnNarrow
                    ? "hidden"
                    : "relative flex flex-1 min-w-0 min-h-0 flex-col"
                }
              >
                {renderFloatingBotPill()}
                {renderChatPane({
                  cid: primaryChannelId,
                  title: selectedBot?.name || selectedChannel?.name || t("navChat"),
                  kind: resolvedPrimaryKind,
                  showSessionBar: true,
                })}
              </div>

              {hasTaskPane && (
                <div className="flex flex-1 min-w-0 min-h-0 flex-col">
                  {renderTaskPane(!isWideViewport)}
                </div>
              )}

              {hasSideChatPane && activeSideChat && (
                <div
                  className="bs-side-chat-pane flex flex-1 min-w-0 min-h-0 flex-col"
                  data-testid="side-chat-pane"
                >
                  {renderSideChatHeader(activeSideChat)}
                  <div className="flex flex-1 min-h-0 flex-col">
                    {renderChatPane({
                      cid: activeSideChat.channelId,
                      title: activeSideChat.name,
                      kind: "bot_side_chat",
                      showSessionBar: !isWideViewport,
                    })}
                  </div>
                </div>
              )}
            </div>
          );
        })() : activeSection === "outcomes" ? (
          <ChunkErrorBoundary locale={locale}>
            <Suspense fallback={null}>
              <LazyOutcomesView
                preview={{ appearance, bridge, onPreviewAttachment: setPreviewDoc }}
                key={[
                  session?.authScope,
                  captureSeq,
                  goalTarget.id,
                  goalTarget.calendar,
                  goalTarget.seq,
                ].join(":")}
                refreshSeq={goalRefresh} onPendingChange={goalBadge.update}
                api={api} locale={locale} enterprisePaused={enterprisePaused} bots={snapshot?.bots}
                desktopHost={!!desktopHost} collapsed={!sidebarPresence.shown}
                activity={snapshot?.activeRuns.filter(isVisibleActiveRun).flatMap(run => {
                  const bot = snapshot.bots.find(b => b.id === run.botId);
                  if (!bot || run.origin === "outcome") return [];
                  const channel = snapshot.channels.find(c => c.id === run.channelId);
                  return [{
                    id: run.id,
                    title: channel?.name || t("goActivity"),
                    bot: bot.name,
                    date: run.startedAt || run.createdAt,
                    open: () => channel ? selectChannel(channel.id) : selectBot(bot.id),
                  }];
                })}
                initialTab={
                  goalTarget.libraryNoteId
                    ? "notes"
                    : goalTarget.calendar
                      ? "goalCalendar"
                      : "goalOverview"
                }
                onOpenLibraryNote={(entryId) => {
                  setGoalTarget((prev) => ({
                    libraryNoteId: entryId,
                    seq: (prev.seq ?? 0) + 1,
                  }));
                  setActiveSection("outcomes");
                }}
                notes={
                  <Suspense fallback={null}>
                    <LazyNotesWorkspace
                      api={api}
                      bots={snapshot?.bots ?? []}
                      locale={locale}
                      appearance={appearance}
                      enterprisePaused={enterprisePaused}
                      refreshSeq={libraryRefreshSeq + goalRefresh}
                      initialNoteId={goalTarget.libraryNoteId}
                      onInitialNoteConsumed={handleInitialNoteConsumed}
                      onOpenOutcome={(id) => {
                        setGoalTarget((prev) => ({ id, seq: (prev.seq ?? 0) + 1 }));
                        setActiveSection("outcomes");
                      }}
                      onOpenChannel={(channelId) => {
                        selectChannel(channelId);
                        setActiveSection("chat");
                      }}
                    />
                  </Suspense>
                }
                library={
                  <Suspense fallback={null}>
                    <LazyLibraryView
                      api={api}
                      bots={snapshot?.bots ?? []}
                      locale={locale}
                      accountName={accountDisplayName}
                      enterprisePaused={enterprisePaused}
                      refreshSeq={libraryRefreshSeq + goalRefresh}
                      appearance={appearance}
                      onPreviewDocument={setPreviewDoc}
                      onOpenOutcome={(id) => {
                        setGoalTarget((prev) => ({ id, seq: (prev.seq ?? 0) + 1 }));
                        setActiveSection("outcomes");
                      }}
                      onOpenChannel={(channelId) => {
                        selectChannel(channelId);
                        setActiveSection("chat");
                      }}
                    />
                  </Suspense>
                }
                initialId={goalTarget.id} />
            </Suspense>
          </ChunkErrorBoundary>
        ) : activeSection === "routines" ? (
          <ChunkErrorBoundary locale={locale}>
            <Suspense fallback={null}>
              <LazyRoutinesView bots={snapshot?.bots} api={api} locale={locale} enterprisePaused={enterprisePaused} />
            </Suspense>
          </ChunkErrorBoundary>
        ) : null}
      </section>

      {/* Right-side Inspector: docked when the chat column still fits beside it, otherwise a
          floating drawer over the chat (always on narrow/mobile viewports) */}
      {inspectorPresence.mounted && activeSection === "chat" && inspectorBody && (
        <>
          {inspectorFloating ? (
            <aside
              data-testid="inspector-mobile-drawer"
              data-state={inspectorPresence.shown ? "open" : "closed"}
              aria-hidden={!inspectorOpen || undefined}
              className="bs-inspector-drawer fixed inset-y-2 right-2 z-[var(--z-drawer)] w-[min(360px,calc(100vw-16px))] bs-canvas-card flex flex-col shadow-xl"
            >
              {inspectorBody}
            </aside>
          ) : (
            <aside
              data-testid="workspace-inspector"
              data-state={inspectorPresence.shown ? "open" : "closed"}
              aria-hidden={!inspectorOpen || undefined}
              className="bs-inspector-shell"
            >
              <div
                data-state={inspectorPresence.shown ? "open" : "closed"}
                className="bs-inspector-panel flex flex-col"
              >
                {inspectorBody}
              </div>
            </aside>
          )}
        </>
      )}

      {/* Enterprise collaboration center (enterprise spaces only) */}
      {enterpriseCenterOpen && (
        <ChunkErrorBoundary locale={locale} compact>
          <Suspense fallback={null}>
            <LazyEnterpriseCenterModal
              open={enterpriseCenterOpen}
              onOpenChange={(nextOpen) => {
                setEnterpriseCenterOpen(nextOpen);
                if (!nextOpen) {
                  setEnterpriseLocalRefreshSeq((n) => n + 1);
                }
              }}
              isEnterprise={isEnterprise}
              api={api}
              sessionToken={session?.token ?? null}
              locale={locale}
              bots={snapshot?.bots ?? []}
              enterprisePaused={enterprisePaused}
              refreshSeq={enterprisePanelRefresh}
              initialPanel={enterpriseCenterPanel}
              focusProjectId={enterpriseCenterFocusProjectId}
              onOpenBot={(botId, prompt, colleague) => {
                setSelectedProjectId(null);
                selectBot(botId);
                setActiveSection("chat");
                if (prompt) setQueuedPrompt({ id: Date.now(), text: prompt, botId, colleague });
              }}
              onOpenProjectChat={(projectId) => {
                setSelectedProjectId(projectId);
                setActiveSection("chat");
                reloadEnterpriseProjects();
              }}
              onChanged={() => {
                setEnterpriseLocalRefreshSeq((n) => n + 1);
                reloadEnterpriseProjects();
                void refreshSnapshot();
              }}
            />
          </Suspense>
        </ChunkErrorBoundary>
      )}

      {/* Floating Plugin Center */}
      {pluginsOpen && (
        <ChunkErrorBoundary locale={locale} compact>
          <Suspense fallback={null}>
            <LazyPluginCenterModal
              open={pluginsOpen}
              onOpenChange={(nextOpen) => {
                setPluginsOpen(nextOpen);
                if (!nextOpen) {
                  setPluginsInitialView("featured");
                  setStorageComposerRefreshSeq((s) => s + 1);
                }
              }}
              api={api}
              bridge={bridge}
              authScope={session?.authScope ?? "personal"}
              locale={locale}
              isEnterprise={isEnterprise}
              enterprisePaused={enterprisePaused}
              bots={snapshot?.bots ?? []}
              initialView={pluginsInitialView}
              onChanged={() => void refreshSnapshot()}
              onUseRecipe={(prompt) => {
                setPluginsOpen(false);
                setActiveSection("chat");
                setQueuedPrompt({ id: Date.now(), text: prompt });
              }}
            />
          </Suspense>
        </ChunkErrorBoundary>
      )}

      {/* Persistent Version Mismatch Banner (Desktop personal spaces only) */}
      <VersionMismatchBanner
        api={api}
        bridge={bridge}
        locale={locale}
        isHostedWeb={isHostedWeb}
        isEnterprise={isEnterprise}
        onOpenUpdates={() => {
          setDeepLinkSettingsTab("updates");
          setDeepLinkSettingsPanel(null);
          setSettingsOpen(true);
        }}
      />

      <DesktopUpdateDialog bridge={bridge} locale={locale} enabled={desktopUpdatesEnabled} />

      {/* Floating Settings Modal */}
      {settingsOpen && (
        <SettingsModal
          open={settingsOpen}
          onOpenChange={(open) => {
            setSettingsOpen(open);
            if (!open) {
              setDeepLinkSettingsTab(null);
              setDeepLinkSettingsPanel(null);
              setFeatureSettingsSeq((n) => n + 1);
            }
          }}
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
          accountName={accountDisplayName}
          accountDetail={accountSubtitle}
          bots={snapshot?.bots ?? []}
          initialTab={deepLinkSettingsTab}
          initialPanel={deepLinkSettingsPanel}
          onChangeLocale={onChangeLocale}
          onChangeAppearance={onChangeAppearance}
          onChangeAccent={onChangeAccent}
          onToggleGlassDisabled={onToggleGlassDisabled}
          onShortcutsChanged={setShortcuts}
          onRecordingChange={setShortcutRecording}
          onSignOut={() => {
            setSettingsOpen(false);
            void signOut();
          }}
          onSwitchServer={
            !isHostedWeb && session?.mode === "live"
              ? () => {
                  setSettingsOpen(false);
                  switchServer();
                }
              : undefined
          }
        />
      )}

      {/* Full-Format Lazy-Loaded Document & Media Preview Modal */}
      {previewDoc && (
        <ChunkErrorBoundary locale={locale} compact>
          <Suspense fallback={null}>
            <LazyAttachmentPreviewModal
              doc={previewDoc}
              open={Boolean(previewDoc)}
              onOpenChange={(open) => {
                if (!open) setPreviewDoc(null);
              }}
              locale={locale}
              appearance={appearance}
              api={api}
              bridge={bridge}
              onFollowUp={(doc, question) => {
                setActiveSection("chat");
                doc.onReply?.();
                let file: IncomingAttachmentFile | undefined;
                if (doc.libraryItemId && doc.bytes) {
                  const { name, mimeType, bytes, assetSha256 } = doc;
                  file = assetSha256
                    ? { name, mimeType, kind: "preuploaded", uploadedAssetSha256: assetSha256, byteSize: bytes.byteLength }
                    : { name, mimeType, bytes };
                }
                setQueuedPrompt({ id: Date.now(), text: `[${doc.name}] ${question}`, file });
              }}
            />
          </Suspense>
        </ChunkErrorBoundary>
      )}

      {/* Sidebar Bot Row Right-Click Context Menu (Pin / Unpin / Move to section) */}
      {contextMenu && (
        <div
          ref={contextMenuRef}
          role="menu"
          className="bs-menu bs-glass-overlay fixed min-w-[148px]"
          style={{
            left: contextMenuPos?.left ?? contextMenu.x,
            top: contextMenuPos?.top ?? contextMenu.y,
            maxHeight: `calc(100vh - ${CONTEXT_MENU_VIEWPORT_PADDING * 2}px)`,
          }}
          onPointerDown={(e) => e.stopPropagation()}
        >
          {(() => {
            const targetItem = rosterItems.find((it) => it.id === contextMenu.itemId);
            if (!targetItem || targetItem.kind !== "bot" || !targetItem.bot || sideChatsUnsupported) {
              return null;
            }
            const botTarget = targetItem.bot;
            return (
              <>
                <button
                  type="button"
                  role="menuitem"
                  data-testid="bot-context-new-side-chat"
                  disabled={enterprisePaused}
                  className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)] disabled:opacity-50 disabled:cursor-not-allowed"
                  onClick={() => {
                    setContextMenu(null);
                    void createSideChat(botTarget.id);
                  }}
                >
                  <span className="bs-menu-item-icon">
                    <MessageSquare strokeWidth={1.75} />
                  </span>
                  <span>{t("inspectorNewSideChat")}</span>
                </button>
                <div role="separator" className="bs-menu-separator" />
              </>
            );
          })()}
          <button
            type="button"
            role="menuitem"
            className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)]"
            onClick={() => {
              togglePinItem(contextMenu.itemId);
              setContextMenu(null);
            }}
          >
            <span className="bs-menu-item-icon">
              {pinnedSet.has(contextMenu.itemId) ? (
                <PinOff strokeWidth={1.75} />
              ) : (
                <Pin strokeWidth={1.75} />
              )}
            </span>
            <span>{pinnedSet.has(contextMenu.itemId) ? t("unpinBot") : t("pinBot")}</span>
          </button>
          <div role="separator" className="bs-menu-separator" />
          {sidebarSections.length > 0 && (
            <div className="bs-menu-label px-2.5 pt-1 pb-0.5 text-[11.5px] text-[var(--text-tertiary)]">
              {t("sectionMoveTo")}
            </div>
          )}
          {sidebarSections.map((section) => {
            const current = sectionByChannel[contextMenu.itemId] === section.id;
            return (
              <button
                key={section.id}
                type="button"
                role="menuitem"
                disabled={current}
                className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)] disabled:cursor-default"
                onClick={() => {
                  sidebarLayout.moveToSection(contextMenu.itemId, section.id);
                  setContextMenu(null);
                }}
              >
                <span className="bs-menu-item-icon">
                  {current ? <Check strokeWidth={1.75} /> : <FolderInput strokeWidth={1.75} />}
                </span>
                <span className="min-w-0 flex-1 truncate text-left">
                  {section.name || t("sectionDefaultName")}
                </span>
              </button>
            );
          })}
          <button
            type="button"
            role="menuitem"
            className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)]"
            onClick={() => {
              createSectionFor(contextMenu.itemId);
              setContextMenu(null);
            }}
          >
            <span className="bs-menu-item-icon">
              <FolderPlus strokeWidth={1.75} />
            </span>
            <span>{t("sectionNew")}</span>
          </button>
          {sectionByChannel[contextMenu.itemId] &&
            sidebarSections.some((s) => s.id === sectionByChannel[contextMenu.itemId]) && (
              <button
                type="button"
                role="menuitem"
                className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)]"
                onClick={() => {
                  sidebarLayout.moveToSection(contextMenu.itemId, null);
                  setContextMenu(null);
                }}
              >
                <span className="bs-menu-item-icon">
                  <FolderMinus strokeWidth={1.75} />
                </span>
                <span>{t("sectionRemoveFrom")}</span>
              </button>
            )}
          {(() => {
            const targetItem = rosterItems.find((it) => it.id === contextMenu.itemId);
            if (targetItem?.kind === "group" && api?.deleteGroup) {
              return (
                <>
                  <div role="separator" className="bs-menu-separator" />
                  <button
                    type="button"
                    role="menuitem"
                    data-danger=""
                    disabled={enterprisePaused}
                    className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)] disabled:opacity-50 disabled:cursor-not-allowed"
                    onClick={() => {
                      requestDisbandGroup({ id: targetItem.channelId, name: targetItem.name });
                      setContextMenu(null);
                    }}
                  >
                    <span className="bs-menu-item-icon">
                      <Trash2 strokeWidth={1.75} />
                    </span>
                    <span>{t("disbandGroupMenu")}</span>
                  </button>
                </>
              );
            }
            if (!targetItem || targetItem.kind !== "bot" || !targetItem.bot) return null;
            const botTarget = targetItem.bot;
            return (
              <>
                <div role="separator" className="bs-menu-separator" />
                <button
                  type="button"
                  role="menuitem"
                  data-danger=""
                  disabled={enterprisePaused}
                  className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)] disabled:opacity-50 disabled:cursor-not-allowed"
                  onClick={() => {
                    setClearBotError(null);
                    setClearBotTarget(botTarget);
                    setContextMenu(null);
                  }}
                >
                  <span className="bs-menu-item-icon">
                    <Eraser strokeWidth={1.75} />
                  </span>
                  <span>{t("clearBotHistoryMenu")}</span>
                </button>
                {!botTarget.isPrimary && (
                  <button
                    type="button"
                    role="menuitem"
                    data-danger=""
                    disabled={enterprisePaused}
                    className="bs-menu-item w-full cursor-pointer hover:bg-[var(--menu-item-highlight)] disabled:opacity-50 disabled:cursor-not-allowed"
                    onClick={() => {
                      setDeleteBotError(null);
                      setDeleteBotTarget(botTarget);
                      setContextMenu(null);
                    }}
                  >
                    <span className="bs-menu-item-icon">
                      <Trash2 strokeWidth={1.75} />
                    </span>
                    <span>{t("deleteBotMenu")}</span>
                  </button>
                )}
              </>
            );
          })()}
        </div>
      )}

      {/* Clear Bot History Confirmation Modal */}
      <Modal
        open={Boolean(clearBotTarget)}
        onOpenChange={(open) => {
          if (!open && !clearingBot) {
            setClearBotTarget(null);
            setClearBotError(null);
          }
        }}
        size="sm"
        icon={<AlertTriangle strokeWidth={1.75} />}
        title={t("clearBotHistoryModalTitle")}
        description={
          clearBotTarget
            ? `${t("clearBotHistoryModalDescPrefix")}${clearBotTarget.name}${t("clearBotHistoryModalDescSuffix")}`
            : undefined
        }
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={clearingBot}
              onClick={() => {
                setClearBotTarget(null);
                setClearBotError(null);
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger-solid"
              size="sm"
              loading={clearingBot}
              disabled={clearingBot || enterprisePaused}
              onClick={() => void handleClearBotHistoryConfirm()}
            >
              {clearingBot ? t("clearBotHistoryClearing") : t("clearBotHistoryConfirmBtn")}
            </Button>
          </>
        }
      >
        {clearBotError && (
          <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
            {clearBotError}
          </p>
        )}
      </Modal>

      {/* Remove Saved Space Confirmation Modal */}
      <Modal
        open={Boolean(removeSpaceTarget)}
        onOpenChange={(open) => {
          if (!open) setRemoveSpaceTarget(null);
        }}
        size="sm"
        icon={<AlertTriangle strokeWidth={1.75} />}
        title={t("removeSpaceModalTitle")}
        description={t("removeSpaceModalDesc")}
        closeLabel={t("close")}
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setRemoveSpaceTarget(null)}>
              {t("cancel")}
            </Button>
            <Button
              variant="danger-solid"
              size="sm"
              data-testid="account-space-remove-confirm"
              onClick={() => {
                if (removeSpaceTarget) void removeSpace(removeSpaceTarget.space);
                setRemoveSpaceTarget(null);
              }}
            >
              {t("removeSpaceConfirmBtn")}
            </Button>
          </>
        }
      >
        {removeSpaceTarget && (
          <div className="rounded-lg bg-surface-subtle px-3 py-2">
            <p className="truncate text-[13px] font-medium text-[var(--text-primary)]">{removeSpaceTarget.name}</p>
            <p className="truncate text-caption text-[var(--text-tertiary)]">{removeSpaceTarget.space.serverUrl}</p>
          </div>
        )}
      </Modal>

      {/* Delete Bot Second-Confirmation Modal */}
      <Modal
        open={Boolean(deleteBotTarget)}
        onOpenChange={(open) => {
          if (!open && !deletingBot) {
            setDeleteBotTarget(null);
            setDeleteBotError(null);
          }
        }}
        size="sm"
        icon={<AlertTriangle strokeWidth={1.75} />}
        title={t("deleteBotModalTitle")}
        description={
          deleteBotTarget
            ? `${t("deleteBotModalDescPrefix")}${deleteBotTarget.name}${t("deleteBotModalDescSuffix")}`
            : undefined
        }
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={deletingBot}
              onClick={() => {
                setDeleteBotTarget(null);
                setDeleteBotError(null);
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger-solid"
              size="sm"
              loading={deletingBot}
              disabled={deletingBot || enterprisePaused}
              onClick={() => void handleDeleteBotConfirm()}
            >
              {deletingBot ? t("deleteBotDeleting") : t("deleteBotConfirmBtn")}
            </Button>
          </>
        }
      >
        {deleteBotError && (
          <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
            {deleteBotError}
          </p>
        )}
      </Modal>

      {/* Disband Group Second-Confirmation Modal */}
      <Modal
        open={Boolean(disbandGroupTarget)}
        onOpenChange={(open) => {
          if (!open && !disbandingGroup) {
            setDisbandGroupTarget(null);
            setDisbandGroupError(null);
          }
        }}
        size="sm"
        icon={<AlertTriangle strokeWidth={1.75} />}
        title={t("disbandGroupModalTitle")}
        description={
          disbandGroupTarget
            ? `${t("disbandGroupModalDescPrefix")}${disbandGroupTarget.name}${t("disbandGroupModalDescSuffix")}`
            : undefined
        }
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={disbandingGroup}
              onClick={() => {
                setDisbandGroupTarget(null);
                setDisbandGroupError(null);
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger-solid"
              size="sm"
              loading={disbandingGroup}
              disabled={disbandingGroup || enterprisePaused}
              onClick={() => void handleDisbandGroupConfirm()}
              data-testid="disband-group-confirm-btn"
            >
              {disbandingGroup ? t("disbandGroupDisbanding") : t("disbandGroupConfirmBtn")}
            </Button>
          </>
        }
      >
        {disbandGroupError && (
          <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
            {disbandGroupError}
          </p>
        )}
      </Modal>

      {/* Create New Bot Modal */}
      <Modal
        open={createBotOpen}
        onOpenChange={(open) => {
          setCreateBotOpen(open);
          if (!open) setCreateBotError(null);
        }}
        title={t("createBotModalTitle")}
        maxWidthClass="max-w-[420px]"
      >
        <form onSubmit={handleCreateBotSubmit} className="space-y-4">
          <div className="flex items-center gap-3">
            <span className="w-14 h-14 rounded-full overflow-hidden shrink-0 inline-flex items-center justify-center bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
              <BotAvatar
                icon={newBotPreviewLook.icon}
                color={newBotPreviewLook.color}
                size={56}
              />
            </span>
            <div className="min-w-0 flex-1">
              <div className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                {newBotName.trim() || t("onbBotTitle")}
              </div>
              <div className="text-caption text-[var(--text-tertiary)] truncate">
                {newBotTitle.trim() || t("onbBotSubtitle")}
              </div>
            </div>
          </div>

          <Input
            label={t("onbBotNameLabel")}
            value={newBotName}
            onChange={(e) => setNewBotName(e.target.value)}
            placeholder={t("createBotNamePlaceholder")}
            autoFocus
            required
          />

          <Input
            label={t("onbBotRoleLabel")}
            value={newBotTitle}
            onChange={(e) => setNewBotTitle(e.target.value)}
            placeholder={t("createBotRolePlaceholder")}
          />

          {createBotError && (
            <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
              {createBotError}
            </p>
          )}

          <div className="flex items-center justify-end gap-2 pt-1">
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setCreateBotOpen(false)}
              disabled={creatingBot}
            >
              {t("cancel")}
            </Button>
            <Button
              type="submit"
              variant="primary"
              size="sm"
              loading={creatingBot}
              disabled={!newBotName.trim() || creatingBot}
            >
              {creatingBot ? t("onbCreatingBot") : t("onbCreateBotBtn")}
            </Button>
          </div>
        </form>
      </Modal>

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
      <Modal
        open={Boolean(sideChatRenameTarget)}
        onOpenChange={(o) => {
          if (!o) setSideChatRenameTarget(null);
        }}
        size="sm"
        title={t("sideChatRename")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              type="button"
              onClick={() => setSideChatRenameTarget(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              type="submit"
              form="side-chat-pane-rename-form"
              disabled={!sideChatRenameValue.trim()}
            >
              {t("save")}
            </Button>
          </div>
        }
      >
        <form
          id="side-chat-pane-rename-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (!sideChatRenameTarget || !sideChatRenameValue.trim()) return;
            const target = sideChatRenameTarget;
            const nextName = sideChatRenameValue.trim();
            setSideChatRenameTarget(null);
            void renameSideChat(target.botId, target.channelId, nextName);
          }}
        >
          <Input
            value={sideChatRenameValue}
            onChange={(e) => setSideChatRenameValue(e.target.value)}
            placeholder={t("sideChatRenamePrompt")}
            autoFocus
          />
        </form>
      </Modal>
      <Modal
        open={Boolean(sideChatDeleteTarget)}
        onOpenChange={(o) => {
          if (!o && !sideChatDeleting) setSideChatDeleteTarget(null);
        }}
        size="sm"
        title={t("sideChatDeleteConfirmTitle")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              type="button"
              disabled={sideChatDeleting}
              onClick={() => setSideChatDeleteTarget(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={sideChatDeleting}
              onClick={async () => {
                if (!sideChatDeleteTarget || sideChatDeleting) return;
                setSideChatDeleting(true);
                try {
                  await deleteSideChat(sideChatDeleteTarget.botId, sideChatDeleteTarget.channelId);
                  setSideChatDeleteTarget(null);
                } finally {
                  setSideChatDeleting(false);
                }
              }}
            >
              {t("sideChatDelete")}
            </Button>
          </div>
        }
      >
        <p className="text-body-sm text-[var(--text-secondary)] leading-relaxed">
          {t("sideChatDeleteConfirmBody")}
        </p>
      </Modal>
    </div>
    </DurableSendProvider>
    </DocumentJobProvider>
    </TooltipProvider>
  );
}
