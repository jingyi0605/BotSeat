import { InlineComposer, type ComposerInput } from "./InlineComposer";
import { MessageReferences, taskIds, useDelegationTasks } from "./DelegationReferences";
import { BotAvatar } from "../../components/brand/BotAvatar";
import {
  Fragment,
  Suspense,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type ClipboardEvent,
  type FocusEvent,
  type FormEvent,
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  CheckCheck,
  Clock,
  Copy,
  HardDrive,
  History,
  MessageSquarePlus,
  Mic,
  OctagonX,
  Paperclip,
  Pencil,
  RefreshCw,
  Reply,
  Settings2,
  Share2,
  Sparkles,
  Target,
  Upload,
  Users,
  X,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  ContextMenuPopover,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  lazyWithRetry,
  MarkdownText,
  SearchInput,
  Spinner,
  StatusDot,
  type ContextMenuItemSpec,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { tVoice } from "../../i18n/voice";
import { IdentityHistoryDialog } from "../memory/IdentityHistoryDialog";
import { finalReplyRunId, useReplyPreview, type ActiveReplyPreview } from "./useReplyPreview";
import { SmoothStreamContent } from "./SmoothStreamContent";
import { useStickToBottom } from "./useStickToBottom";
import { useVirtualWindow } from "./useVirtualWindow";
import {
  MessageReactions,
  ReactionPickerTrigger,
  isReactionSupportedForMessage,
  parseMessageReactions,
} from "./MessageReactions";
import { useOptionalWorkspace } from "../../stores/workspace";
import type { DelegationOption } from "../enterprise/colleagueSearch";
import { useDelegationContacts, type ColleagueOption } from "../enterprise/colleagueDirectory";
import { ColleagueTag, colleagueName } from "../enterprise/ColleagueTag";
import { createEnterpriseClient } from "../enterprise/client";
import { QuickDelegationDialog } from "../enterprise/QuickDelegationDialog";
import { InstanceStatusDot, statusKey, useEntT } from "../enterprise/shared";
import { useColleaguePicker } from "../enterprise/useColleaguePicker";
import { DelegationChatCard } from "../enterprise/DelegationChatCard";
import { DesktopJobCard } from "./DesktopJobCard";
import {
  ExternalDeliveryStatus,
  ExternalSourceBadge,
  externalDeliveryOf,
  externalSourceOf,
} from "./ExternalMessageMeta";
import type { WorkspaceApi } from "../../lib/api-client";
import { formatByteSize, validateAttachmentBatch } from "../../lib/attachments";
import { fileDragContainsFiles, filesFromClipboard, pastedFileName } from "../../lib/file-drop";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import { maybeRefreshLocationOnSend } from "../../lib/user-location";
import {
  readCachedChannelDetail,
  writeCachedChannelDetail,
} from "../../lib/workspace-cache";
import {
  clearChatDraft,
  flushChatDraftsToHost,
  hasUnloadedChatDraftAttachments,
  hydrateChatDraftAttachments,
  hydrateChatDraftsFromHost,
  readChatDraft,
  readChatDraftAttachments,
  resolveChatDraftKey,
  toChatDraftReply,
  writeChatDraft,
  writeChatDraftAttachments,
  type ChatDraftReply,
  type DraftColleague,
  canStartColleague,
  intactColleague,
} from "../../lib/chat-drafts";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  ChannelActivityRun,
  ChannelDetailSnapshot,
  ChannelUnread,
  ChatMessage,
  ComposerStorageConnection,
  DurableSendEntry,
  PluginSkillSummary,
  PreviewDocumentTarget,
  ReplyQuoteSnapshot,
} from "../../lib/types";
import {
  DurableSendScheduler,
  useDurableSend,
  type IncomingAttachmentFile,
} from "../../stores/durable-send";
import { RemoteFilePickerModal } from "../storage/RemoteFilePickerModal";
import { LiveVoiceLayer } from "../voice/LiveVoiceLayer";
import { useVoiceNote } from "../voice/useVoiceRecorder";
import { createDictateGesture } from "../../lib/dictate-gesture";
import { VoiceMemoLayer } from "../voice/VoiceMemoLayer";
import { conversationTargets, useConversationStop } from "./ConversationStop";
import {
  ComposerAttachmentTray,
  isImageAttachment,
  attachmentCaption,
  MessageAttachments,
  PendingMessageAttachments,
  type AttachmentLabels,
} from "./ChatAttachments";
import { isCardCaption } from "./cardLabels";
import type { SecretSubmissionPayload } from "./ChatCards";

const LazyChatCardRenderer = lazyWithRetry(() =>
  import("./ChatCards").then((m) => ({ default: m.ChatCardRenderer })),
);
import {
  A2AActivityRow,
  A2AExchangeSheet,
  BotThinkingSlot,
  IdleGapTimestamp,
  MessageBubbleRow,
  VoiceConversationCard,
  useThinkingPresence,
  type A2AExchangePhase,
  ChatEmptyState,
  ChatLoadingState,
} from "./ChatTranscript";
import {
  appendThinkingIndicatorToGroup,
  collapseA2ATimeline,
  collapseVoiceTimeline,
  continuesMessageGroup,
  formatIdleGapTimestamp,
  formatMessageFullDateTime,
  formatMessageTime,
  groupChatActivity,
  isActiveRun,
  isVisibleSystemTimelineEvent,
  messageGroupPosition,
  parseSystemTimelineEvent,
  a2aProjectionFor,
  selectA2AExchangeMessages,
  shouldShowIdleGapTimestamp,
  thinkingActivityKey,
  voiceSessionIdFor,
} from "./transcript";

interface ComposerMentionOption {
  id: string;
  kind: "skill" | "bot" | "everyone" | "colleague" | "delegation";
  task?: DelegationOption;
  colleague?: ColleagueOption;
  label: string;
  handle: string;
  description?: string | null;
  icon?: string | null;
  color?: string | null;
  avatarUrl?: string | null;
}

interface ActiveMentionQuery {
  trigger: "@" | "#";
  start: number;
  end: number;
  query: string;
}

function detectMentionQuery(text: string, caretPos: number, colleagues: boolean): ActiveMentionQuery | null {
  const before = text.slice(0, Math.max(0, caretPos));
  const hash = colleagues && before.match(/#([\p{L}\p{M}\p{N}._'’-]*)$/u);
  const employee = hash && canStartColleague(before.slice(0, hash.index)) && hash;
  const match = employee || before.match(/(?:^|\s)@([\p{L}\p{N}:._-]*)$/u);
  if (!match) return null;
  const query = match[1] ?? "";
  const start = caretPos - query.length - 1;
  return { trigger: employee ? "#" : "@", start, end: caretPos, query: employee ? query : query.toLocaleLowerCase("en-US") };
}

function getMessageCopyText(msg: ChatMessage): string {
  const trimmed = msg.content.trim();
  if (trimmed) return trimmed;
  if (msg.attachments && msg.attachments.length > 0) {
    return msg.attachments.map((att) => att.name).join("\n");
  }
  return "";
}

const REPLY_EXCERPT_MAX_CHARS = 60;

function buildReplyExcerpt(msg: ChatMessage): string {
  return getMessageCopyText(msg).replace(/\s+/g, " ").slice(0, REPLY_EXCERPT_MAX_CHARS);
}

function formatMessageShareText(
  msg: ChatMessage,
  channelTitle: string,
  resolvedSenderName?: string,
): string {
  const body = getMessageCopyText(msg);
  if (!body) return "";
  if (msg.senderKind === "bot") {
    const senderLabel = resolvedSenderName || msg.senderName || channelTitle;
    const header =
      senderLabel && senderLabel !== channelTitle
        ? `${senderLabel} (${channelTitle})`
        : senderLabel || channelTitle;
    return `${header}:\n${body}`;
  }
  return body;
}

async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to execCommand fallback below.
    }
  }
  if (typeof document === "undefined") return false;
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.opacity = "0";
  textarea.style.pointerEvents = "none";
  document.body.appendChild(textarea);
  textarea.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch {
    ok = false;
  } finally {
    textarea.remove();
  }
  return ok;
}

export interface ChatViewProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  authScope?: string;
  channelId: string | null;
  channelTitle: string;
  /** Primary Bot ID for a direct 1:1 bot conversation, used as fallback when message lacks senderBotId. */
  defaultBotId?: string | null;
  bots: BotSummary[];
  locale?: Locale;
  enterprisePaused: boolean;
  isEnterprise: boolean;
  /** True while the initial workspace bootstrap snapshot is still loading before channelId resolves. */
  workspaceLoading?: boolean;
  /** Channel kind (`bot_dm`, `group`, ...); group chats show sender names, avatars and group activity. */
  channelKind?: string | null;
  /** Increments whenever SSE/poll delivers a new event for this channel, triggering live refresh. */
  refreshSeq?: number;
  unread?: ChannelUnread;
  onChannelRead?: () => void;
  /** Increments when the user triggers the `stopActiveBranch` shortcut. */
  stopBranchSignal?: number;
  /** Increments when the user triggers the `dictation` shortcut to toggle voice note capture. */
  dictationSignal?: number;
  /** Standalone Fn key down/up forwarded by the macOS host (hold to dictate, double press hands-free). */
  fnDictation?: { pressed: boolean; seq: number } | null;
  /** Optional lazy rich-media Markdown renderer slot injected by the shell (zero cross-feature coupling). */
  renderRichContent?: (
    content: string,
    compact?: boolean,
    options?: { richBlocks?: boolean; streaming?: boolean },
  ) => ReactNode;
  /** Optional lazy structured presentation renderer slot injected by the shell. */
  renderPresentation?: (presentation: NonNullable<ChatMessage["presentation"]>) => ReactNode;
  /** Optional preview opener injected by the shell. */
  onPreviewAttachment?: (doc: PreviewDocumentTarget) => void;
  /** Optional follow-up draft pushed from the preview modal. */
  queuedPrompt?: { id: number; text: string; file?: IncomingAttachmentFile; colleague?: DraftColleague } | null;
  onPromptConsumed?: () => void;
  /** Opens the inspector's activity log for a bot (clicked from the live status row). */
  onOpenActivity?: (target: { botId: string; runId: string | null }) => void;
  /** Syncs the polled channel activity back to workspace-level activeRuns state. */
  onActivityRunsChange?: (channelId: string, runs: ChannelActivityRun[]) => void;
  /** Opens Plugin Center directly to the `category:storage` section. */
  onOpenStoragePlugins?: () => void;
  /** Incremented when Plugin Center closes so connected storage drives refresh. */
  storageRefreshSeq?: number;
  /** Optional callback to open a newly imported bot's chat (defaults to WorkspaceContext.selectBot). */
  onSelectBot?: (botId: string) => void;
  /** Optional callback to open a routine in the bot inspector from a timeline event pill. */
  onOpenRoutine?: (routineId: string) => void;
  /** Optional callback to open an outcome in the Outcomes view from an outcome card. */
  onOpenOutcome?: (outcomeId: string) => void;
  /** Optional callback to refresh workspace bots/channels (defaults to WorkspaceContext.refreshSnapshot). */
  onRefreshWorkspace?: () => Promise<void> | void;
  /** Optional bar rendered inside the measured composer dock directly above the input glass surface. */
  aboveComposerBar?: ReactNode;
  /** Starts a new temporary session quoting the selected bot message. */
  onStartSideChatFromMessage?: (msg: ChatMessage) => void | Promise<void>;
}

const EMPTY_MESSAGES: ChatMessage[] = [];

function formatMessage(template: string, vars?: Record<string, string | number>): string {
  if (!vars) return template;
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    name in vars ? String(vars[name]) : match,
  );
}

export function ChatView({
  api,
  bridge = hostBridge,
  authScope = "default",
  channelId,
  channelTitle,
  defaultBotId = null,
  bots,
  locale = "zh-CN",
  enterprisePaused,
  isEnterprise,
  workspaceLoading = false,
  channelKind = null,
  refreshSeq = 0,
  unread,
  onChannelRead,
  stopBranchSignal = 0,
  dictationSignal = 0,
  fnDictation = null,
  renderRichContent,
  renderPresentation,
  onPreviewAttachment,
  queuedPrompt,
  onPromptConsumed,
  onOpenActivity,
  onActivityRunsChange,
  onOpenStoragePlugins,
  storageRefreshSeq = 0,
  onSelectBot,
  onOpenRoutine,
  onOpenOutcome,
  onRefreshWorkspace,
  aboveComposerBar,
  onStartSideChatFromMessage,
}: ChatViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const entT = useEntT(locale);
  const isGroupChat = channelKind === "group";
  const botsById = useMemo(() => new Map(bots.map((bot) => [bot.id, bot])), [bots]);
  const resolveBotForMessage = useCallback(
    (msg: ChatMessage): BotSummary | undefined => {
      if (msg.senderKind !== "bot") return undefined;
      const rawBotId =
        msg.senderBotId ??
        (msg as ChatMessage & { sender_bot_id?: string | null }).sender_bot_id ??
        null;
      if (rawBotId) {
        const direct = botsById.get(rawBotId);
        if (direct) return direct;
      }
      if (defaultBotId) {
        const fallback = botsById.get(defaultBotId);
        if (fallback) return fallback;
      }
      if (msg.senderName && msg.senderName !== "bot") {
        return bots.find((b) => b.name === msg.senderName);
      }
      return undefined;
    },
    [bots, botsById, defaultBotId],
  );
  const resolveSenderDisplayName = useCallback(
    (msg: ChatMessage): string => {
      if (msg.senderKind === "bot") {
        const sender = resolveBotForMessage(msg);
        if (sender?.name) return sender.name;
        if (msg.senderName && msg.senderName !== "bot") return msg.senderName;
        return channelTitle;
      }
      return msg.senderName;
    },
    [channelTitle, resolveBotForMessage],
  );
  const [loadedDetail, setLoadedDetail] = useState<{
    authScope: string;
    snapshot: ChannelDetailSnapshot;
  } | null>(null);
  const draftKey = resolveChatDraftKey({ channelId, channelKind, defaultBotId });
  const draftTargetId = draftKey ? `${authScope}\0${draftKey}` : null;
  const [loadedDraftTarget, setLoadedDraftTarget] = useState<string | null>(draftTargetId);
  const [draft, setDraft] = useState<string>(() => readChatDraft(authScope, draftKey)?.text ?? "");
  const [sending, setSending] = useState(false);
  const [replyTo, setReplyTo] = useState<ChatDraftReply | null>(
    () => readChatDraft(authScope, draftKey)?.replyTo ?? null,
  );
  const [activityRuns, setActivityRuns] = useState<ChannelActivityRun[]>([]);
  const [localRefreshSeq, setLocalRefreshSeq] = useState(0);
  const pollActivityNowRef = useRef<(() => void) | null>(null);
  const onActivityRunsChangeRef = useRef(onActivityRunsChange);
  onActivityRunsChangeRef.current = onActivityRunsChange;
  const [exchange, setExchange] = useState<{ peerId: string; phase: A2AExchangePhase } | null>(
    null,
  );
  const [skills, setSkills] = useState<PluginSkillSummary[]>([]);
  const [mentionQuery, setMentionQuery] = useState<ActiveMentionQuery | null>(null);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [pendingFiles, setPendingFiles] = useState<IncomingAttachmentFile[]>(() =>
    readChatDraftAttachments(authScope, draftKey),
  );
  const draftTargetRef = useRef({ authScope, draftKey, targetId: draftTargetId, bridge });
  draftTargetRef.current = { authScope, draftKey, targetId: draftTargetId, bridge };
  const draftTextRef = useRef<string>(draft);
  draftTextRef.current = draft;
  const replyToRef = useRef<ChatDraftReply | null>(replyTo);
  replyToRef.current = replyTo;
  const pendingFilesRef = useRef<IncomingAttachmentFile[]>(pendingFiles);
  pendingFilesRef.current = pendingFiles;
  const [draggingFiles, setDraggingFiles] = useState(false);
  const chatRootRef = useRef<HTMLDivElement | null>(null);
  const [storageConnections, setStorageConnections] = useState<ComposerStorageConnection[]>([]);
  const [activeStoragePicker, setActiveStoragePicker] =
    useState<ComposerStorageConnection | null>(null);
  const [transcriptionReady, setTranscriptionReady] = useState(false);
  const [attachError, setAttachError] = useState<string | null>(null);

  // Switch active composer draft synchronously when switching bot/conversation or space
  // without writing the previous conversation's draft into the new target.
  if (loadedDraftTarget !== draftTargetId) {
    setLoadedDraftTarget(draftTargetId);
    const stored = readChatDraft(authScope, draftKey);
    const nextText = stored?.text ?? "";
    const nextReply = stored?.replyTo ?? null;
    const nextFiles = readChatDraftAttachments(authScope, draftKey);
    draftTextRef.current = nextText;
    replyToRef.current = nextReply;
    pendingFilesRef.current = nextFiles;
    setDraft(nextText);
    setReplyTo(nextReply);
    if (channelKind === "bot_side_chat" && nextReply) {
      window.requestAnimationFrame(() => composerInputRef.current?.focus());
    }
    setPendingFiles(nextFiles);
    setAttachError(null);
  }

  const updateDraft = useCallback(
    (nextOrUpdater: string | ((prev: string) => string), options?: { immediate?: boolean; colleague?: DraftColleague | null }) => {
      const { authScope: scope, draftKey: key, bridge: host } = draftTargetRef.current;
      const prev = draftTextRef.current;
      const next = typeof nextOrUpdater === "function" ? nextOrUpdater(prev) : nextOrUpdater;
      draftTextRef.current = next;
      setDraft(next);
      writeChatDraft(
        scope,
        key,
        { text: next, replyTo: replyToRef.current, colleague: options?.colleague },
        { bridge: host, immediate: options?.immediate },
      );
    },
    [],
  );

  const updateReplyTo = useCallback(
    (
      nextOrUpdater:
        | ChatMessage
        | ChatDraftReply
        | null
        | ((prev: ChatDraftReply | null) => ChatMessage | ChatDraftReply | null),
    ) => {
      const { authScope: scope, draftKey: key, bridge: host } = draftTargetRef.current;
      const prev = replyToRef.current;
      const rawNext = typeof nextOrUpdater === "function" ? nextOrUpdater(prev) : nextOrUpdater;
      const next = toChatDraftReply(rawNext);
      replyToRef.current = next;
      setReplyTo(next);
      writeChatDraft(
        scope,
        key,
        { text: draftTextRef.current, replyTo: next },
        { bridge: host, immediate: true },
      );
    },
    [],
  );

  const updatePendingFiles = useCallback(
    (
      nextOrUpdater:
        | IncomingAttachmentFile[]
        | ((prev: IncomingAttachmentFile[]) => IncomingAttachmentFile[]),
    ) => {
      const { authScope: scope, draftKey: key, bridge: host } = draftTargetRef.current;
      const prev = pendingFilesRef.current;
      const next = typeof nextOrUpdater === "function" ? nextOrUpdater(prev) : nextOrUpdater;
      pendingFilesRef.current = next;
      setPendingFiles(next);
      writeChatDraftAttachments(scope, key, next, { bridge: host });
    },
    [],
  );

  // Hydrate persisted draft attachments (IndexedDB on Web, native disk on PC) on mount or switch.
  useEffect(() => {
    if (!draftKey || !hasUnloadedChatDraftAttachments(authScope, draftKey)) return;
    let cancelled = false;
    const expectedTargetId = draftTargetId;
    void hydrateChatDraftAttachments(authScope, draftKey, bridge).then((restored) => {
      if (cancelled || restored === null) return;
      if (draftTargetRef.current.targetId !== expectedTargetId) return;
      if (pendingFilesRef.current.length === 0 && restored.length > 0) {
        pendingFilesRef.current = restored;
        setPendingFiles(restored);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [authScope, bridge, draftKey, draftTargetId]);

  // Hydrate persisted drafts from the native Tauri host store on PC startup / scope switch.
  useEffect(() => {
    let cancelled = false;
    void hydrateChatDraftsFromHost(authScope, bridge).then((changed) => {
      if (cancelled || !changed) return;
      const { authScope: scope, draftKey: key, targetId } = draftTargetRef.current;
      if (scope !== authScope || !key) return;
      const hydrated = readChatDraft(scope, key);
      if (!hydrated) return;
      if (draftTextRef.current === "" && replyToRef.current === null) {
        draftTextRef.current = hydrated.text;
        replyToRef.current = hydrated.replyTo ?? null;
        setDraft(hydrated.text);
        setReplyTo(hydrated.replyTo ?? null);
      }
      if (pendingFilesRef.current.length === 0 && (hydrated.attachments?.length ?? 0) > 0) {
        void hydrateChatDraftAttachments(scope, key, bridge).then((restored) => {
          if (cancelled || restored === null) return;
          if (draftTargetRef.current.targetId !== targetId) return;
          if (pendingFilesRef.current.length === 0 && restored.length > 0) {
            pendingFilesRef.current = restored;
            setPendingFiles(restored);
          }
        });
      }
    });
    return () => {
      cancelled = true;
    };
  }, [authScope, bridge]);

  // Flush pending native desktop draft writes on conversation switch, hide, unload, or unmount.
  useEffect(() => {
    const flush = () => {
      void flushChatDraftsToHost(authScope);
    };
    const onVisibilityChange = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        flush();
      }
    };
    window.addEventListener("beforeunload", flush);
    window.addEventListener("pagehide", flush);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("beforeunload", flush);
      window.removeEventListener("pagehide", flush);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      flush();
    };
  }, [authScope, draftTargetId]);

  useEffect(() => {
    let cancelled = false;
    if (enterprisePaused || !api?.getTranscriptionSettings) {
      setTranscriptionReady(false);
      return;
    }
    void api
      .getTranscriptionSettings()
      .then((cfg) => {
        if (!cancelled) {
          setTranscriptionReady(Boolean(cfg?.configured || cfg?.enabled));
        }
      })
      .catch(() => {
        if (!cancelled) setTranscriptionReady(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, enterprisePaused, isEnterprise, refreshSeq]);

  useEffect(() => {
    let cancelled = false;
    if (!api?.getPluginsComposer) return;
    void api
      .getPluginsComposer()
      .then((res) => {
        if (!cancelled) {
          setStorageConnections(res.storageConnections ?? []);
        }
      })
      .catch(() => {
        if (!cancelled) setStorageConnections([]);
      });
    return () => {
      cancelled = true;
    };
  }, [api, storageRefreshSeq, refreshSeq]);

  const handleActOnPluginWrite = useCallback(
    async (
      action: "approve_once" | "approve_always" | "approve_always_plugin" | "deny",
      approvalId: string,
    ) => {
      if (!api) return;
      try {
        if (action === "deny") {
          if (!api.denyApprovalRequest) return;
          await api.denyApprovalRequest(approvalId);
        } else {
          if (!api.approveApprovalRequest) return;
          await api.approveApprovalRequest(approvalId, {
            alwaysAllowTool: action === "approve_always" || action === "approve_always_plugin",
            alwaysAllowPlugin: action === "approve_always_plugin",
          });
        }
      } finally {
        setLocalRefreshSeq((s) => s + 1);
      }
    },
    [api],
  );

  const handleActOnCredentialApproval = useCallback(
    async (
      action: "approve" | "deny",
      approvalId: string,
      options?: {
        allowInRoutines?: boolean;
        grantMode?: "once" | "temporary" | "permanent";
        grantDurationSeconds?: number;
      },
    ) => {
      if (!api) return;
      if (action === "deny") {
        if (!api.denyApprovalRequest) return;
        await api.denyApprovalRequest(approvalId);
      } else {
        if (!api.approveApprovalRequest) return;
        await api.approveApprovalRequest(approvalId, {
          grantMode: options?.grantMode,
          allowInRoutines: options?.allowInRoutines === true,
          grantDurationSeconds: options?.grantDurationSeconds,
        });
      }
      setLocalRefreshSeq((s) => s + 1);
    },
    [api],
  );
  const [localQueuedEntries, setLocalQueuedEntries] = useState<DurableSendEntry[]>([]);
  const [awaitingReplyByChannel, setAwaitingReplyByChannel] = useState<
    Record<string, { startedAt: number; lastBotMessageId: string | null } | undefined>
  >({});
  const [contextMenu, setContextMenu] = useState<{
    message: ChatMessage;
    x: number;
    y: number;
  } | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);
  const [identityChangeEvent, setIdentityChangeEvent] = useState<{
    botId: string;
    revisionId: string;
    previousRevisionId: string | null;
    source?: string;
    charCount?: number;
    restoredFromId?: string | null;
  } | null>(null);
  const [expandedRoutineTriggerIds, setExpandedRoutineTriggerIds] = useState<Record<string, boolean>>({});

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const composerInputRef = useRef<ComposerInput | null>(null);
  const composerFormRef = useRef<HTMLFormElement | null>(null);

  const insertTranscriptAtCaret = useCallback((text: string) => {
    const clean = text.trim();
    if (!clean) return;
    const el = composerInputRef.current;
    updateDraft((prev) => {
      if (!el) return prev ? `${prev}${/\s$/.test(prev) ? "" : " "}${clean}` : clean;
      const start = el.selectionStart ?? prev.length;
      const end = el.selectionEnd ?? start;
      const before = prev.slice(0, start);
      const after = prev.slice(end);
      const needsLeadSpace = before.length > 0 && !/\s$/.test(before);
      const needsTrailSpace = after.length > 0 && !/^\s/.test(after);
      const inserted = `${needsLeadSpace ? " " : ""}${clean}${needsTrailSpace ? " " : ""}`;
      const nextCaret = before.length + inserted.length;
      window.requestAnimationFrame(() => {
        const input = composerInputRef.current;
        if (input) {
          input.focus();
          input.setSelectionRange(nextCaret, nextCaret);
        }
      });
      return `${before}${inserted}${after}`;
    });
  }, [updateDraft]);

  const voiceNote = useVoiceNote({
    api,
    configured: transcriptionReady && !enterprisePaused,
    locale,
    onTranscript: insertTranscriptAtCaret,
  });

  const voiceNoteRef = useRef(voiceNote);
  voiceNoteRef.current = voiceNote;
  const lastDictationSignalRef = useRef(dictationSignal);
  useEffect(() => {
    if (dictationSignal === lastDictationSignalRef.current) return;
    lastDictationSignalRef.current = dictationSignal;
    const vn = voiceNoteRef.current;
    if (vn.state === "recording") {
      vn.stop();
    } else if ((vn.state === "idle" || vn.state === "error") && vn.available && !enterprisePaused) {
      void vn.start();
    }
  }, [dictationSignal, enterprisePaused]);

  const enterprisePausedRef = useRef(enterprisePaused);
  enterprisePausedRef.current = enterprisePaused;
  const fnGesture = useMemo(
    () =>
      createDictateGesture({
        state: () => voiceNoteRef.current.state,
        active: () => voiceNoteRef.current.active,
        start: () => {
          const vn = voiceNoteRef.current;
          if (vn.available && !enterprisePausedRef.current) void vn.start();
        },
        stop: () => voiceNoteRef.current.stop(),
        cancel: () => voiceNoteRef.current.cancel(),
        elapsedMs: () => voiceNoteRef.current.elapsedMs,
      }),
    [],
  );
  useEffect(() => () => fnGesture.reset(), [fnGesture]);
  const lastFnSeqRef = useRef(fnDictation?.seq ?? 0);
  useEffect(() => {
    if (!fnDictation || fnDictation.seq === lastFnSeqRef.current) return;
    lastFnSeqRef.current = fnDictation.seq;
    if (fnDictation.pressed) fnGesture.press();
    else fnGesture.release();
  }, [fnDictation, fnGesture]);

  const primaryVoiceBot = useMemo(
    () => (defaultBotId ? botsById.get(defaultBotId) : undefined) ?? bots[0] ?? null,
    [bots, botsById, defaultBotId],
  );
  const liveVoicePrimaryBot = isGroupChat ? (bots[0] ?? primaryVoiceBot) : primaryVoiceBot;
  const canShowLiveVoice = Boolean(
    !enterprisePaused &&
      channelId &&
      liveVoicePrimaryBot &&
      (channelKind === "bot_dm" || channelKind === "group" || !channelKind),
  );
  // Set when the user sends, so the next stream update jumps to the bottom.
  const forceScrollRef = useRef(false);
  const feedbackTimerRef = useRef<number | null>(null);
  const localSchedulerRef = useRef<DurableSendScheduler | null>(null);
  const authScopeRef = useRef(authScope);
  authScopeRef.current = authScope;
  const loadedDetailRef = useRef<{
    authScope: string;
    snapshot: ChannelDetailSnapshot;
  } | null>(null);
  loadedDetailRef.current = loadedDetail;
  const matchedDetail =
    loadedDetail &&
    loadedDetail.authScope === authScope &&
    loadedDetail.snapshot.channelId === channelId
      ? loadedDetail.snapshot
      : null;
  const cachedDetail = useMemo(
    () =>
      channelId && authScope !== "default"
        ? readCachedChannelDetail(authScope, channelId)
        : null,
    [authScope, channelId],
  );
  const activeDetail =
    matchedDetail ?? (cachedDetail && cachedDetail.messages.length > 0 ? cachedDetail : null);
  const isHistoryLoading =
    workspaceLoading || Boolean(api && channelId && activeDetail === null);
  const sharedDurableSend = useDurableSend();
  const workspace = useOptionalWorkspace();
  const currentUserId = workspace?.snapshot?.workspace.userId ?? null;
  const handleSelectBot = useCallback(
    (botId: string) => {
      if (onSelectBot) {
        onSelectBot(botId);
        return;
      }
      workspace?.selectBot(botId);
      workspace?.setActiveSection("chat");
    },
    [onSelectBot, workspace],
  );
  const handleRefreshWorkspace = useCallback(async () => {
    if (onRefreshWorkspace) {
      await onRefreshWorkspace();
      return;
    }
    await workspace?.refreshSnapshot();
  }, [onRefreshWorkspace, workspace]);

  const handleToggleReaction = useCallback(
    async (msg: ChatMessage, emoji: string) => {
      if (!api?.toggleMessageReaction || enterprisePaused) return;
      try {
        const updated = await api.toggleMessageReaction(msg.id, emoji);
        setLoadedDetail((prev) => {
          if (!prev || prev.snapshot.channelId !== msg.channelId) return prev;
          const nextMessages = prev.snapshot.messages.map((m) =>
            m.id === msg.id ? { ...m, metadata: updated.metadata } : m,
          );
          const nextSnap = { ...prev.snapshot, messages: nextMessages };
          if (prev.authScope !== "default") {
            writeCachedChannelDetail(prev.authScope, nextSnap);
          }
          return { ...prev, snapshot: nextSnap };
        });
      } catch {
        // Ignore transient network errors; next sync will reconcile state.
      }
    },
    [api, enterprisePaused],
  );

  useEffect(() => {
    if (!api?.listPluginSkills) {
      setSkills([]);
      return;
    }
    let cancelled = false;
    void api
      .listPluginSkills()
      .then((list) => {
        if (!cancelled) setSkills(Array.isArray(list) ? list : []);
      })
      .catch(() => {
        if (!cancelled) setSkills([]);
      });
    return () => {
      cancelled = true;
    };
  }, [api]);

  const canMentionColleague = Boolean(
    isEnterprise && !enterprisePaused && channelKind === "bot_dm" && channelId &&
    defaultBotId && botsById.get(defaultBotId)?.isPrimary && api?.requestJson,
  );
  const pickingColleague = canMentionColleague && mentionQuery?.trigger === "#";
  const enterpriseClient = useMemo(
    () => canMentionColleague ? createEnterpriseClient(api ?? null) : null,
    [api, canMentionColleague],
  );
  const picker = useColleaguePicker(api, enterpriseClient, pickingColleague ? draftTargetId : null);
  const [quickTask, setQuickTask] = useState<{ task: DelegationOption; target: string; offset: number } | null>(null);
  useEffect(() => { setQuickTask(null); }, [draftTargetId, channelId, enterpriseClient]);
  const selectedColleague = canMentionColleague && draft.includes("#")
    ? intactColleague(draft, readChatDraft(authScope, draftKey)?.colleague)
    : undefined;
  const mentionGroupId = isGroupChat && mentionQuery ? channelId : null;
  const [mentionRoster, setMentionRoster] = useState<{
    channelId: string;
    authScope: string;
    ids: string[] | null;
  } | null>(null);

  // Fetch once per open picker so changes to the group are reflected on the next mention.
  useEffect(() => {
    setMentionRoster(null);
    if (!mentionGroupId || !api?.getGroupMemberBotIds) return;
    const controller = new AbortController();
    void api
      .getGroupMemberBotIds(mentionGroupId, controller.signal)
      .catch(() => null)
      .then((ids) => {
        if (!controller.signal.aborted) {
          setMentionRoster({ channelId: mentionGroupId, authScope, ids });
        }
      });
    return () => controller.abort();
  }, [api, authScope, mentionGroupId]);

  const memberIds =
    mentionRoster?.channelId === mentionGroupId && mentionRoster.authScope === authScope
      ? mentionRoster.ids
      : undefined;
  const loadingMembers = Boolean(mentionGroupId && api?.getGroupMemberBotIds && memberIds === undefined);

  const filteredMentions = useMemo<ComposerMentionOption[]>(() => {
    if (!mentionQuery || loadingMembers) return [];
    const q = mentionQuery.query;
    if (mentionQuery.trigger === "#") {
      const matches = picker?.search?.(q);
      if (!matches) return [];
      const tasks: ComposerMentionOption[] = matches.delegations.map(({ delegation, counterpart }) => ({
        id: "delegation:" + delegation.id,
        kind: "delegation",
        label: delegation.title || entT("untitledDelegation"),
        handle: delegation.id,
        description: [entT(statusKey(delegation.status)), colleagueName(counterpart), counterpart.description]
          .filter(Boolean).join(" · "),
        task: { delegation, counterpart },
      }));
      return [...tasks, ...matches.colleagues.map((colleague) => ({
        id: "colleague:" + colleague.userId,
        kind: "colleague" as const,
        label: colleague.displayName,
        handle: colleague.displayName,
        description: colleague.description,
        colleague,
      }))];
    }
    const candidates = isGroupChat
      ? (memberIds ?? []).flatMap((id) => botsById.get(id) ?? [])
      : bots;
    const botItems: ComposerMentionOption[] = candidates.map((b) => ({
      id: `bot:${b.id}`,
      kind: "bot",
      label: b.name,
      handle: isGroupChat ? b.name : b.name.replace(/\s+/g, "-"),
      description: b.title || b.description,
      icon: b.icon,
      color: b.color,
      avatarUrl: b.avatarUrl,
    }));
    if (isGroupChat && !q) return botItems;

    const skillItems: ComposerMentionOption[] = skills.map((s) => ({
      id: `skill:${s.id}`,
      kind: "skill",
      label: s.name || s.slug,
      handle: (s.slug || s.name).replace(/\s+/g, "-"),
      description: s.description,
    }));
    const everyoneItem: ComposerMentionOption[] =
      candidates.length >= 2
        ? [{
            id: "__everyone__",
            kind: "everyone",
            label: "everyone",
            handle: isGroupChat ? "all" : "everyone",
          }]
        : [];
    const mentionOptions = isGroupChat
      ? [...botItems, ...everyoneItem, ...skillItems]
      : [...skillItems, ...everyoneItem, ...botItems];
    if (!q) return mentionOptions;
    return mentionOptions.filter(
      (opt) =>
        opt.label.toLocaleLowerCase("en-US").includes(q) ||
        opt.handle.toLocaleLowerCase("en-US").includes(q) ||
        (opt.description ?? "").toLocaleLowerCase("en-US").includes(q),
    );
  }, [bots, botsById, isGroupChat, loadingMembers, memberIds, mentionQuery, picker, entT, skills]);

  const mentionListId = useId();
  const mentionPopoverRef = useRef<HTMLDivElement | null>(null);
  const mentionListRef = useRef<HTMLDivElement | null>(null);
  const activeOptionId = filteredMentions[mentionIndex] ? mentionListId + "-" + mentionIndex : undefined;
  useLayoutEffect(() => {
    // Scroll only the results. scrollIntoView can also move the header and chat.
    const list = mentionListRef.current;
    const active = list?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!list || !active) return;
    const top = active.offsetTop;
    const bottom = top + active.offsetHeight;
    if (mentionIndex === 0) list.scrollTop = 0;
    else if (top < list.scrollTop) list.scrollTop = top;
    else if (bottom > list.scrollTop + list.clientHeight) list.scrollTop = bottom - list.clientHeight;
  }, [mentionIndex, mentionQuery, picker]);

  const changeColleagueSearch = (query: string) => {
    // Keep the original # range intact until the user chooses a result.
    setMentionQuery((prev) => prev && { ...prev, query });
    setMentionIndex(0);
  };
  const handleMentionBlur = (event: FocusEvent<HTMLElement>) => {
    const next = event.relatedTarget;
    if (next instanceof Node && (composerInputRef.current?.contains(next) || mentionPopoverRef.current?.contains(next))) return;
    setMentionQuery(null);
  };

  const syncMentionAtCaret = (nextValue: string, caretPos: number | null) => {
    const found = detectMentionQuery(nextValue, caretPos ?? nextValue.length, canMentionColleague);
    setMentionQuery(found);
    setMentionIndex(0);
  };

  const applyMentionOption = (option: ComposerMentionOption) => {
    if (!mentionQuery) return;
    const inserted = `${mentionQuery.trigger}${option.handle} `;
    let before = draft.slice(0, mentionQuery.start);
    let after = draft.slice(mentionQuery.end);
    if (option.task && draftTargetId) {
      // Keep private drafts and attachments out of the shared response.
      updateDraft(before + after);
      setMentionQuery(null);
      setMentionIndex(0);
      setQuickTask({ task: option.task, target: draftTargetId, offset: before.length });
      return;
    }
    if (option.colleague && selectedColleague) {
      // A human delegation has one recipient. A second selection replaces the first.
      const previous = "#" + selectedColleague.displayName;
      const start = draft.indexOf(previous);
      if (mentionQuery.start === start) {
        // The caret may be in the middle of the selected name.
        after = draft.slice(start + previous.length).replace(/^ /, "");
      } else {
        const remove = (part: string) => part.replace(previous + " ", "").replace(previous, "");
        before = remove(before);
        after = remove(after);
      }
    }
    const nextCaret = before.length + inserted.length;
    updateDraft(before + inserted + after, { colleague: option.colleague });
    setMentionQuery(null);
    setMentionIndex(0);
    window.requestAnimationFrame(() => {
      const el = composerInputRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(nextCaret, nextCaret);
      }
    });
  };

  const handleComposerKeyDown = (event: KeyboardEvent<HTMLTextAreaElement | HTMLInputElement | HTMLDivElement>) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;
    const inSearch = event.currentTarget instanceof HTMLInputElement;
    if (mentionQuery && event.key === "Escape") {
      event.preventDefault();
      setMentionQuery(null);
      if (inSearch) composerInputRef.current?.focus();
      return;
    }
    if (pickingColleague && !inSearch && ["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) {
      setMentionQuery(null);
      return;
    }
    if (!mentionQuery || filteredMentions.length === 0) {
      // Enter sends, Shift+Enter inserts a newline; ignore while an IME is composing.
      if (
        event.key === "Enter" &&
        !event.shiftKey &&
        !event.altKey
      ) {
        event.preventDefault();
        if (!loadingMembers && !pickingColleague) composerFormRef.current?.requestSubmit();
      }
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setMentionIndex((i) => (i + 1) % filteredMentions.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setMentionIndex((i) => (i - 1 + filteredMentions.length) % filteredMentions.length);
    } else if (event.key === "Enter" || event.key === "Tab") {
      event.preventDefault();
      const target = filteredMentions[mentionIndex] ?? filteredMentions[0];
      if (target) applyMentionOption(target);
    }
  };

  const appendDeliveredMessage = (delivered: ChatMessage) => {
    if (delivered.senderKind === "user") {
      forceScrollRef.current = true;
      // A new turn usually starts right away once delivered; poll immediately and once more shortly after.
      pollActivityNowRef.current?.();
      window.setTimeout(() => pollActivityNowRef.current?.(), 250);
    }
    setLoadedDetail((prev) => {
      const currentScope = authScopeRef.current;
      if (!prev || prev.authScope !== currentScope || prev.snapshot.channelId !== delivered.channelId) {
        return prev;
      }
      if (prev.snapshot.messages.some((m) => m.id === delivered.id)) return prev;
      const next = { ...prev.snapshot, messages: [...prev.snapshot.messages, delivered] };
      if (currentScope !== "default") {
        writeCachedChannelDetail(currentScope, next);
      }
      return { authScope: currentScope, snapshot: next };
    });
  };

  // Subscribe to workspace-level singleton DurableSendProvider when available
  useEffect(() => {
    if (!sharedDurableSend) return;
    return sharedDurableSend.subscribeDelivered(appendDeliveredMessage);
  }, [sharedDurableSend]);

  // Fallback local scheduler strictly for isolated unit-test mounts without DurableSendProvider
  useEffect(() => {
    if (sharedDurableSend) {
      localSchedulerRef.current?.dispose();
      localSchedulerRef.current = null;
      return;
    }
    localSchedulerRef.current?.dispose();
    localSchedulerRef.current = null;
    setLocalQueuedEntries([]);

    if (!api) return;
    const scheduler = new DurableSendScheduler({
      scope: authScope,
      api,
      bridge,
      onQueueChange: (items) => setLocalQueuedEntries(items),
      onDelivered: (delivered) => appendDeliveredMessage(delivered),
    });
    localSchedulerRef.current = scheduler;
    void scheduler.restoreAndFlush();

    const onOnline = () => {
      void scheduler.flush(true);
    };
    window.addEventListener("online", onOnline);
    return () => {
      window.removeEventListener("online", onOnline);
      scheduler.dispose();
      localSchedulerRef.current = null;
    };
  }, [sharedDurableSend, api, authScope, bridge]);

  const queuedEntries = sharedDurableSend ? sharedDurableSend.items : localQueuedEntries;

  // Track the floating composer's height so the message stream keeps its last line visible.
  const [composerDockHeight, setComposerDockHeight] = useState(0);
  const composerObserverRef = useRef<ResizeObserver | null>(null);
  const attachComposerForm = useCallback((el: HTMLFormElement | null) => {
    composerFormRef.current = el;
    composerObserverRef.current?.disconnect();
    composerObserverRef.current = null;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => setComposerDockHeight(el.offsetHeight));
    observer.observe(el);
    composerObserverRef.current = observer;
  }, []);

  // Auto-grow the composer textarea with its content, capped at 6 lines by CSS max-height.
  useLayoutEffect(() => {
    const el = composerInputRef.current;
    if (!(el instanceof HTMLTextAreaElement)) return;
    el.style.height = "auto";
    const maxHeight = Number.parseFloat(window.getComputedStyle(el).maxHeight);
    const next = el.scrollHeight;
    const capped = Number.isFinite(maxHeight) && maxHeight > 0 ? Math.min(next, maxHeight) : next;
    el.style.height = `${capped}px`;
    el.dataset.overflow = String(Number.isFinite(maxHeight) && next > maxHeight);
  }, [draft]);

  // ---- Transcript projection (structured timeline) ----
  const tv = useCallback(
    (key: AppMessageKey, vars?: Record<string, string | number>) =>
      formatMessage(translate(locale, key), vars),
    [locale],
  );
  const transcriptMessages = activeDetail?.messages ?? EMPTY_MESSAGES;
  const visibleTranscriptMessages = useMemo(
    () =>
      transcriptMessages.filter((msg) => {
        if (a2aProjectionFor(msg) || voiceSessionIdFor(msg) !== null) return true;
        const sysEvent = parseSystemTimelineEvent(msg);
        if (sysEvent) return isVisibleSystemTimelineEvent(sysEvent);
        if (msg.attachments && msg.attachments.length > 0) return true;
        if (msg.card || msg.metadata?.desktopJob != null) return true;
        if (msg.senderKind === "bot" && msg.presentation && renderPresentation) return true;
        if (msg.replyTo) return true;
        if (msg.senderKind === "user" && msg.readReceipt) return true;
        if (parseMessageReactions(msg.metadata, currentUserId).length > 0) return true;
        return attachmentCaption(msg.content, msg.attachments).trim().length > 0;
      }),
    [transcriptMessages, renderPresentation, currentUserId],
  );
  const mainMessages = useMemo(
    () =>
      visibleTranscriptMessages.filter(
        (m) => !a2aProjectionFor(m) && voiceSessionIdFor(m) === null,
      ),
    [visibleTranscriptMessages],
  );
  const mainIndexById = useMemo(
    () => new Map(mainMessages.map((m, i) => [m.id, i])),
    [mainMessages],
  );
  const timeline = useMemo(
    () =>
      collapseVoiceTimeline(
        collapseA2ATimeline(visibleTranscriptMessages, activeDetail?.stoppedAt),
      ),
    [visibleTranscriptMessages, activeDetail?.stoppedAt],
  );

  useEffect(() => {
    setExpandedRoutineTriggerIds({});
  }, [channelId]);
  const groupActivity = useMemo(
    () => (isGroupChat ? groupChatActivity(activityRuns, botsById, tv) : null),
    [activityRuns, botsById, isGroupChat, tv],
  );
  const primaryRun =
    activityRuns.find((run) => run.status === "running") ?? activityRuns[0] ?? undefined;
  const wantsThinking = groupActivity
    ? groupActivity.workers.length + groupActivity.readers.length > 0
    : Boolean(primaryRun);
  const thinkingPhase = useThinkingPresence(wantsThinking, isGroupChat ? 160 : 140);
  const thinkingText = groupActivity
    ? groupActivity.text
    : tv(thinkingActivityKey(primaryRun));
  const heldThinking = useRef<{ channelId: string | null; text: string; botId: string | null }>({
    channelId,
    text: thinkingText,
    botId: null,
  });
  if (wantsThinking || heldThinking.current.channelId !== channelId) {
    heldThinking.current = {
      channelId,
      text: thinkingText,
      botId: primaryRun?.botId ?? defaultBotId ?? null,
    };
  }
  const thinkingBot = heldThinking.current.botId
    ? botsById.get(heldThinking.current.botId)
    : undefined;
  const thinkingMounted = thinkingPhase !== "hidden";
  const emptyStateBot = defaultBotId ? botsById.get(defaultBotId) : undefined;

  // Messages that arrive after the first render of a channel get the bubble entrance animation.
  const seenMessagesRef = useRef<{ channelId: string | null; ids: Set<string> }>({
    channelId: null,
    ids: new Set(),
  });
  useEffect(() => {
    if (!activeDetail || activeDetail.channelId !== channelId) return;
    const ids = new Set(activeDetail.messages.map((m) => m.id));
    // Optimistic bubbles already animated in; their delivered message must not pop in again.
    for (const entry of queuedEntries) {
      if (entry.channelId === channelId) ids.add(`nonce:${entry.nonce}`);
    }
    if (seenMessagesRef.current.channelId === channelId) {
      for (const id of seenMessagesRef.current.ids) if (id.startsWith("nonce:")) ids.add(id);
    }
    seenMessagesRef.current = { channelId, ids };
  }, [channelId, activeDetail, queuedEntries]);

  // Stick-to-bottom scrolling: glide after new content while the reader is at the bottom
  // (streamed text grows every frame), and jump to the bottom after the user sends a message
  // or switches conversations.
  const stickToBottom = useStickToBottom();
  // Acknowledge only a page that has reached the server's read boundary.
  // Newer user messages can push the last unread reply off the history page.
  const throughSequence = unread?.throughSequence;
  const throughNotificationSequence = unread?.throughNotificationSequence;
  const caughtUp = Boolean(
    throughSequence && transcriptMessages.some(
      (message) =>
        message.channelId === channelId &&
        message.sequence !== undefined &&
        BigInt(message.sequence) >= BigInt(throughSequence),
    ),
  );
  useEffect(() => {
    if (
      !api?.markChannelRead ||
      !channelId ||
      !caughtUp ||
      !throughSequence ||
      !throughNotificationSequence ||
      stickToBottom.showScrollToBottom ||
      enterprisePaused
    ) return;
    const markRead = api.markChannelRead.bind(api);
    let sent = false;
    let cancelled = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const acknowledge = () => {
      if (sent || document.visibilityState !== "visible" || !document.hasFocus()) return;
      sent = true;
      clearTimeout(retry);
      void markRead(channelId, throughSequence, throughNotificationSequence)
        .then(() => onChannelRead?.())
        .catch(() => {
          if (cancelled) return;
          sent = false;
          retry = setTimeout(acknowledge, 5000);
        });
    };
    acknowledge();
    window.addEventListener("focus", acknowledge);
    document.addEventListener("visibilitychange", acknowledge);
    return () => {
      cancelled = true;
      clearTimeout(retry);
      window.removeEventListener("focus", acknowledge);
      document.removeEventListener("visibilitychange", acknowledge);
    };
  }, [
    api,
    channelId,
    caughtUp,
    throughSequence,
    throughNotificationSequence,
    stickToBottom.showScrollToBottom,
    enterprisePaused,
    onChannelRead,
  ]);

  const scrollElementRef = useRef<HTMLDivElement | null>(null);
  const setScrollContainer = useCallback(
    (el: HTMLDivElement | null) => {
      scrollElementRef.current = el;
      stickToBottom.scrollRef(el);
    },
    [stickToBottom.scrollRef],
  );
  const channelSwitchedRef = useRef(true);
  useLayoutEffect(() => {
    channelSwitchedRef.current = true;
  }, [channelId]);

  const handleRefreshHistoryFromPreview = useCallback(() => {
    setLocalRefreshSeq((n) => n + 1);
  }, []);
  const streamPreviews = useReplyPreview({
    api,
    channelId,
    messages: transcriptMessages,
    refreshSeq: refreshSeq + localRefreshSeq,
    onRefreshHistory: handleRefreshHistoryFromPreview,
  });
  const streamingBotIds = useMemo(
    () => new Set(streamPreviews.map((p) => p.botId).filter((id): id is string => Boolean(id))),
    [streamPreviews],
  );

  const lastMessage = activeDetail?.messages[activeDetail.messages.length - 1];
  const streamPreviewKey = streamPreviews.map((p) => `${p.runId}:${p.text.length}`).join("|");
  const streamContentKey = `${activeDetail?.channelId ?? ""}:${activeDetail?.messages.length ?? 0}:${lastMessage?.id ?? ""}:${lastMessage?.content.length ?? 0}:${queuedEntries.length}:${thinkingMounted}:${streamPreviewKey}`;
  useLayoutEffect(() => {
    if (forceScrollRef.current || channelSwitchedRef.current) {
      forceScrollRef.current = false;
      channelSwitchedRef.current = false;
      stickToBottom.scrollToBottom(true);
      return;
    }
    stickToBottom.follow();
  }, [streamContentKey, composerDockHeight, stickToBottom]);

  // Runs whose live preview was shown here. Their persisted message takes over the preview's row
  // (same React key and bubble component), so the reveal finishes in place and the hand-off from
  // preview to final message neither remounts rich blocks nor replays the entrance animation.
  const streamedRunsRef = useRef<{ channelId: string | null; runs: Set<string> }>({
    channelId,
    runs: new Set(),
  });
  if (streamedRunsRef.current.channelId !== channelId) {
    streamedRunsRef.current = { channelId, runs: new Set() };
  }
  for (const preview of streamPreviews) streamedRunsRef.current.runs.add(preview.runId);
  const persistedRunIds = useMemo(
    () =>
      new Set(
        transcriptMessages
          .map(finalReplyRunId)
          .filter((id): id is string => Boolean(id)),
      ),
    [transcriptMessages],
  );
  // A persisted message replaces its preview in the same render it arrives.
  const visiblePreviews = streamPreviews.filter((p) => !persistedRunIds.has(p.runId));
  // A run may persist several messages (e.g. a question card plus the text reply). Only the
  // latest plain bot reply of a streamed run takes over the preview row, so keys stay unique.
  const streamedRunByMessageId = useMemo(() => {
    const map = new Map<string, string>();
    const claimedRuns = new Set<string>();
    for (let index = timeline.length - 1; index >= 0; index -= 1) {
      const entry = timeline[index];
      if (entry.type !== "message") continue;
      const msg = entry.message;
      const runId = finalReplyRunId(msg);
      if (
        !runId ||
        claimedRuns.has(runId) ||
        !streamedRunsRef.current.runs.has(runId) ||
        msg.senderKind !== "bot" ||
        msg.presentation ||
        msg.card ||
        msg.metadata?.desktopJob != null
      ) {
        continue;
      }
      claimedRuns.add(runId);
      map.set(msg.id, runId);
    }
    return map;
  }, [timeline]);
  const streamedRunOf = (msg: ChatMessage): string | null => streamedRunByMessageId.get(msg.id) ?? null;
  const timelineKeys = useMemo(
    () =>
      timeline.map((entry) => {
        const streamedRun =
          entry.type === "message" ? (streamedRunByMessageId.get(entry.message.id) ?? null) : null;
        return streamedRun ? `run:${streamedRun}` : entry.id;
      }),
    [streamedRunByMessageId, timeline],
  );
  const virtualWindow = useVirtualWindow({
    enabled: true,
    conversationKey: channelId ?? "default",
    itemKeys: timelineKeys,
    scrollElementRef,
    isStuckToBottom: stickToBottom.isStuck,
  });
  const previewBotFor = (preview: ActiveReplyPreview): BotSummary | undefined =>
    preview.botId
      ? botsById.get(preview.botId)
      : defaultBotId
        ? botsById.get(defaultBotId)
        : undefined;

  // Populate composer when preview drawer submits a follow-up question
  const consumedPrompt = useRef<number | null>(null);
  useEffect(() => {
    if (!queuedPrompt?.text || consumedPrompt.current === queuedPrompt.id) return;
    consumedPrompt.current = queuedPrompt.id;
    const colleague = queuedPrompt.colleague;
    updateDraft((current) => {
      const previous = colleague && intactColleague(current, readChatDraft(authScope, draftKey)?.colleague);
      const rest = previous ? current.replace("#" + previous.displayName, "").trimEnd() : current;
      return rest ? rest + "\n" + queuedPrompt.text : queuedPrompt.text;
    }, { colleague });
    const file = queuedPrompt.file;
    if (file) {
      const size = file.kind === "preuploaded" ? file.byteSize : file.bytes.byteLength;
      const result = validateAttachmentBatch(pendingFilesRef.current.length, [{ name: file.name, size, type: file.mimeType }]);
      if (result.ok) updatePendingFiles(current => [...current, file]);
      else setAttachError(translate(locale, result.errors[0]?.code === "TOO_MANY_ATTACHMENTS" ? "attachLimitTooMany"
        : result.errors[0]?.code === "VIDEO_TOO_LARGE" ? "attachLimitVideoTooLarge" : "attachLimitFileTooLarge"));
    }
    onPromptConsumed?.();
  }, [queuedPrompt, onPromptConsumed, locale, updateDraft, updatePendingFiles, authScope, draftKey]);

  useEffect(() => {
    setContextMenu(null);
    setMentionQuery(null);
  }, [authScope, channelId]);

  useEffect(() => {
    return () => {
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current);
      }
    };
  }, []);

  const showActionFeedback = useCallback((message: string) => {
    setActionFeedback(message);
    if (feedbackTimerRef.current !== null) {
      window.clearTimeout(feedbackTimerRef.current);
    }
    feedbackTimerRef.current = window.setTimeout(() => {
      setActionFeedback(null);
      feedbackTimerRef.current = null;
    }, 1800);
  }, []);

  const closeContextMenu = useCallback(() => {
    setContextMenu(null);
  }, []);

  const handleOpenMessageContextMenu = useCallback(
    (event: ReactMouseEvent, msg: ChatMessage) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest("input, textarea, [contenteditable='true']")) {
        return;
      }
      event.preventDefault();
      setContextMenu({ message: msg, x: event.clientX, y: event.clientY });
    },
    [],
  );

  const handleReplyMessage = useCallback((msg: ChatMessage) => {
    updateReplyTo(msg);
    window.requestAnimationFrame(() => {
      composerInputRef.current?.focus();
    });
  }, [updateReplyTo]);

  const handleCopyMessage = useCallback(
    async (msg: ChatMessage) => {
      const text = getMessageCopyText(msg);
      if (!text) return;
      const ok = await copyTextToClipboard(text);
      if (ok) {
        showActionFeedback(translate(locale, "chatMessageCopied"));
      }
    },
    [locale, showActionFeedback],
  );

  const handleShareMessage = useCallback(
    async (msg: ChatMessage) => {
      const text = formatMessageShareText(msg, channelTitle, resolveSenderDisplayName(msg));
      if (!text) return;
      if (typeof navigator !== "undefined" && typeof navigator.share === "function") {
        try {
          await navigator.share({ title: channelTitle, text });
          return;
        } catch (err) {
          if (err instanceof DOMException && err.name === "AbortError") {
            return;
          }
          // Fall through to clipboard share when native share rejects or is unavailable.
        }
      }
      const ok = await copyTextToClipboard(text);
      if (ok) {
        showActionFeedback(translate(locale, "chatMessageSharedCopied"));
      }
    },
    [channelTitle, locale, resolveSenderDisplayName, showActionFeedback],
  );

  const contextMenuItems = useMemo<ContextMenuItemSpec[]>(() => {
    if (!contextMenu) return [];
    const targetMsg = contextMenu.message;
    const hasContent = getMessageCopyText(targetMsg).length > 0;
    const items: ContextMenuItemSpec[] = [
      {
        id: "copy",
        label: translate(locale, "chatMenuCopy"),
        icon: <Copy strokeWidth={1.75} />,
        disabled: !hasContent,
        onSelect: () => void handleCopyMessage(targetMsg),
      },
      {
        id: "share",
        label: translate(locale, "chatMenuShare"),
        icon: <Share2 strokeWidth={1.75} />,
        disabled: !hasContent,
        onSelect: () => void handleShareMessage(targetMsg),
      },
      {
        id: "reply",
        label: translate(locale, "chatMenuReply"),
        icon: <Reply strokeWidth={1.75} />,
        disabled: enterprisePaused,
        onSelect: () => handleReplyMessage(targetMsg),
      },
    ];
    if (onStartSideChatFromMessage && !isGroupChat && targetMsg.senderKind === "bot") {
      items.push({
        id: "side-chat",
        label: translate(locale, "chatMenuSideChat"),
        icon: <MessageSquarePlus strokeWidth={1.75} />,
        disabled: enterprisePaused,
        onSelect: () => void onStartSideChatFromMessage(targetMsg),
      });
    }
    return items;
  }, [
    contextMenu,
    enterprisePaused,
    handleCopyMessage,
    handleReplyMessage,
    handleShareMessage,
    isGroupChat,
    locale,
    onStartSideChatFromMessage,
  ]);

  // Initial load + live incremental refresh whenever SSE updates `refreshSeq` for this channel.
  // Hydrates non-empty per-scope cache immediately while refreshing, and preserves existing
  // messages on outage without flashing the empty-conversation state while loading.
  useEffect(() => {
    if (!api || !channelId) {
      setLoadedDetail(null);
      return;
    }
    let cancelled = false;
    const cached = authScope !== "default" ? readCachedChannelDetail(authScope, channelId) : null;
    const hasCurrentForChannel =
      loadedDetailRef.current?.authScope === authScope &&
      loadedDetailRef.current.snapshot.channelId === channelId;
    if (cached && cached.messages.length > 0 && !hasCurrentForChannel) {
      setLoadedDetail({ authScope, snapshot: cached });
    }
    void api
      .getChannelDetail(channelId)
      .then((snap) => {
        if (cancelled) return;
        setLoadedDetail({ authScope, snapshot: snap });
        if (snap.messages.length === 0) {
          setAwaitingReplyByChannel((prev) => {
            if (!prev[channelId]) return prev;
            const next = { ...prev };
            delete next[channelId];
            return next;
          });
          updateReplyTo((prev) => (prev?.channelId === channelId ? null : prev));
          setContextMenu((prev) => (prev?.message.channelId === channelId ? null : prev));
        }
        if (authScope !== "default") {
          writeCachedChannelDetail(authScope, snap);
        }
      })
      .catch(() => {
        if (
          !cancelled &&
          !(
            loadedDetailRef.current?.authScope === authScope &&
            loadedDetailRef.current.snapshot.channelId === channelId
          )
        ) {
          setLoadedDetail({
            authScope,
            snapshot: cached ?? { channelId, messages: [] },
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [api, authScope, channelId, refreshSeq, localRefreshSeq]);

  const clearAwaitingReply = useCallback((targetChannelId: string) => {
    setAwaitingReplyByChannel((prev) => {
      if (!prev[targetChannelId]) return prev;
      const next = { ...prev };
      delete next[targetChannelId];
      return next;
    });
  }, []);

  const awaitingReply = channelId ? awaitingReplyByChannel[channelId] : undefined;
  const deliveredNonces = useMemo(
    () => new Set(transcriptMessages.map((m) => m.nonce).filter((n): n is string => Boolean(n))),
    [transcriptMessages],
  );
  const channelQueue = useMemo(
    () =>
      queuedEntries.filter(
        (entry) => entry.channelId === channelId && !deliveredNonces.has(entry.nonce),
      ),
    [queuedEntries, channelId, deliveredNonces],
  );
  // A normal in-flight send renders as an optimistic outgoing bubble; only failed or
  // retrying entries surface the durable-queue recovery card.
  const isInFlight = (entry: DurableSendEntry) =>
    entry.retryCount === 0 &&
    (entry.status === "queued" || entry.status === "uploading" || entry.status === "sending");
  const inFlightQueue = useMemo(() => channelQueue.filter(isInFlight), [channelQueue]);
  // Resolve only references from this primary DM. No per-bubble directory requests.
  const hasDelegationPeers = useMemo(() => canMentionColleague && (
    inFlightQueue.some((entry) => entry.delegationRecipientId) ||
    mainMessages.some((message) => {
      if (message.senderKind === "user") return Boolean(message.metadata?.delegationRecipientId);
      const data = message.metadata?.delegationChat;
      return message.senderKind === "bot" && message.senderBotId === defaultBotId &&
        data && typeof data === "object" && (("counterpart" in data && data.counterpart) ||
          ("recipient" in data && data.recipient && "state" in data && data.state === "pending"));
    })
  ), [mainMessages, inFlightQueue, canMentionColleague, defaultBotId]);
  const delegationContacts = useDelegationContacts(api, hasDelegationPeers ? draftTargetId : null);
  const [sentPerson, setSentPerson] = useState<{ target: string; person: DraftColleague }>();
  const messageTaskIds = useMemo(() => canMentionColleague ? [
    ...mainMessages.flatMap((msg) => msg.senderKind === "user" ? taskIds(msg.content) : []),
    ...inFlightQueue.flatMap((entry) => taskIds(entry.content)),
  ] : [], [canMentionColleague, mainMessages, inFlightQueue]);
  const referencedIds = canMentionColleague
    ? [...new Set([...messageTaskIds, ...taskIds(draft)])].sort().join(",") : "";
  const delegationTasks = useDelegationTasks(enterpriseClient, draftTargetId, referencedIds);
  const channelPendingQueue = useMemo(
    () => channelQueue.filter((entry) => !isInFlight(entry)),
    [channelQueue],
  );

  // The leading preview is laid out exactly as its persisted message will be (bubble grouping,
  // idle-gap timestamp) so nothing shifts when the message takes over the row.
  const lastMainMessage = mainMessages.at(-1);
  const leadingPreview = inFlightQueue.length === 0 ? visiblePreviews[0] : undefined;
  const leadingPreviewAsMessage: ChatMessage | null = leadingPreview
    ? {
        id: `preview:${leadingPreview.runId}`,
        channelId: channelId ?? "",
        senderKind: "bot",
        senderBotId: previewBotFor(leadingPreview)?.id ?? leadingPreview.botId ?? null,
        senderName: previewBotFor(leadingPreview)?.name ?? channelTitle,
        content: leadingPreview.text,
        createdAt: new Date().toISOString(),
      }
    : null;
  const previewSeam = Boolean(
    leadingPreviewAsMessage && continuesMessageGroup(lastMainMessage, leadingPreviewAsMessage),
  );
  const previewGapTimestamp =
    leadingPreviewAsMessage &&
    shouldShowIdleGapTimestamp(timeline.at(-1)?.createdAt, leadingPreviewAsMessage.createdAt)
      ? leadingPreviewAsMessage.createdAt
      : null;

  const latestBotMessageId = useMemo(() => {
    for (let i = transcriptMessages.length - 1; i >= 0; i -= 1) {
      if (transcriptMessages[i]?.senderKind === "bot") return transcriptMessages[i]!.id;
    }
    return null;
  }, [transcriptMessages]);

  const hasActiveConversationRun = Boolean(
    channelId && conversationTargets(activityRuns, channelId).expected.length > 0,
  );
  const awaitingReplyRef = useRef(false);
  awaitingReplyRef.current = Boolean(awaitingReply) || inFlightQueue.length > 0;

  // Clear optimistic awaiting-reply state once a real run takes over, a new bot reply arrives,
  // delivery fails into the retry queue, or the safety window expires with no bot response.
  useEffect(() => {
    if (!channelId || !awaitingReply) return;
    if (hasActiveConversationRun) {
      clearAwaitingReply(channelId);
      return;
    }
    if (inFlightQueue.length > 0) return;
    if (channelPendingQueue.length > 0) {
      clearAwaitingReply(channelId);
      return;
    }
    if (latestBotMessageId && latestBotMessageId !== awaitingReply.lastBotMessageId) {
      clearAwaitingReply(channelId);
      return;
    }
    const timer = window.setTimeout(() => clearAwaitingReply(channelId), 6_000);
    return () => window.clearTimeout(timer);
  }, [
    channelId,
    awaitingReply,
    hasActiveConversationRun,
    inFlightQueue.length,
    channelPendingQueue.length,
    latestBotMessageId,
    clearAwaitingReply,
  ]);

  // Live bot activity (thinking / tool captions). When a run finishes, re-read the
  // history so the reply replaces the thinking row even if its event is delayed.
  useEffect(() => {
    setActivityRuns([]);
    if (!api?.getChannelActivity || !channelId) return;
    let cancelled = false;
    let timer: number | undefined;
    let previousActive = 0;
    let requestId = 0;
    const tick = async () => {
      const id = ++requestId;
      if (timer !== undefined) window.clearTimeout(timer);
      timer = undefined;
      try {
        const runs = await api.getChannelActivity!(channelId);
        if (cancelled || id !== requestId) return;
        const active = runs.filter(isActiveRun);
        setActivityRuns((prev) =>
          JSON.stringify(prev) === JSON.stringify(active) ? prev : active,
        );
        onActivityRunsChangeRef.current?.(channelId, active);
        if (active.length < previousActive) setLocalRefreshSeq((n) => n + 1);
        previousActive = active.length;
      } catch {
        // Activity is best-effort; keep the last known state.
      } finally {
        if (!cancelled && id === requestId) {
          const hidden = typeof document !== "undefined" && document.hidden;
          const nextDelay = hidden
            ? 5_000
            : previousActive
              ? 800
              : awaitingReplyRef.current
                ? 300
                : 1_500;
          timer = window.setTimeout(() => void tick(), nextDelay);
        }
      }
    };
    pollActivityNowRef.current = () => void tick();
    return () => {
      cancelled = true;
      pollActivityNowRef.current = null;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [api, authScope, channelId]);

  // Poll on open and on live updates without clearing the last confirmed runs mid-refresh.
  useEffect(() => {
    setExchange(null);
    pollActivityNowRef.current?.();
  }, [api, authScope, channelId, refreshSeq]);

  const stop = useConversationStop({
    api, channelId, channelKind, runs: activityRuns, disabled: enterprisePaused, t,
    starting: inFlightQueue.length > 0 || Boolean(awaitingReply),
    onEarlyStopResolved: clearAwaitingReply,
    pollNow: () => pollActivityNowRef.current?.(),
    refresh: (finished) => {
      setActivityRuns((runs) => {
        const remaining = runs.filter((run) => !finished.includes(run.runId));
        if (channelId) {
          onActivityRunsChangeRef.current?.(channelId, remaining);
        }
        return remaining;
      });
      setLocalRefreshSeq((n) => n + 1);
      pollActivityNowRef.current?.();
    },
  });

  const handleStopRelay = async () => {
    if (!api || !channelId || !activeDetail?.relay?.active) return;
    await api.stopChannelBranch(channelId, activeDetail.relay.branchId);
    setLoadedDetail((prev) =>
      prev && prev.authScope === authScope && prev.snapshot.channelId === channelId && prev.snapshot.relay
        ? {
            authScope: prev.authScope,
            snapshot: { ...prev.snapshot, relay: { ...prev.snapshot.relay, active: false } },
          }
        : prev,
    );
  };

  useEffect(() => {
    if (stopBranchSignal > 0 && activeDetail?.relay?.active) {
      void handleStopRelay();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stopBranchSignal]);

  const attachmentLabels: AttachmentLabels = {
    open: (name) => formatMessage(t("attachOpenFile"), { name }),
    remove: (name) => formatMessage(t("attachRemoveFile"), { name }),
  };

  /** Shared entry for the file picker, clipboard pastes and drops onto the chat. */
  const addFiles = async (selected: File[]) => {
    if (selected.length === 0) return;
    const validation = validateAttachmentBatch(
      pendingFilesRef.current.length,
      selected.map((f) => ({ name: f.name, size: f.size, type: f.type })),
    );
    if (!validation.ok) {
      const code = validation.errors[0]?.code;
      setAttachError(
        code === "TOO_MANY_ATTACHMENTS"
          ? t("attachLimitTooMany")
          : code === "VIDEO_TOO_LARGE"
            ? t("attachLimitVideoTooLarge")
            : t("attachLimitFileTooLarge"),
      );
      return;
    }

    setAttachError(null);
    const loaded: IncomingAttachmentFile[] = [];
    for (const file of selected) {
      const name = pastedFileName(file);
      try {
        const buf = await file.arrayBuffer();
        loaded.push({
          name,
          mimeType: file.type || "application/octet-stream",
          bytes: new Uint8Array(buf),
        });
      } catch {
        // Folders and unreadable entries cannot be attached; keep the readable ones.
        setAttachError(formatMessage(t("attachReadFailed"), { name }));
      }
    }
    if (loaded.length > 0) {
      updatePendingFiles((prev) => [...prev, ...loaded]);
      composerInputRef.current?.focus({ preventScroll: true });
    }
  };

  const handleFileSelection = (event: ChangeEvent<HTMLInputElement>) => {
    const selected = Array.from(event.target.files ?? []);
    event.target.value = "";
    void addFiles(selected);
  };

  const handleComposerPaste = (event: ClipboardEvent<HTMLTextAreaElement | HTMLDivElement>) => {
    const files = filesFromClipboard(event.clipboardData);
    if (files.length === 0) return;
    event.preventDefault();
    if (enterprisePaused) return;
    void addFiles(files);
  };

  const previewPendingFile = (file: IncomingAttachmentFile, index: number) => {
    const toPendingTarget = (
      item: IncomingAttachmentFile,
      idx: number,
    ): PreviewDocumentTarget => ({
      id: `composer-${idx}-${item.name}`,
      name: item.name,
      mimeType: item.mimeType,
      sizeLabel: formatByteSize(item.kind === "preuploaded" ? item.byteSize : item.bytes.byteLength),
      ...(item.kind === "preuploaded"
        ? { assetSha256: item.uploadedAssetSha256 }
        : { bytes: item.bytes }),
    });
    const gallery = isImageAttachment(file.name, file.mimeType)
      ? pendingFiles.flatMap((item, idx) =>
          isImageAttachment(item.name, item.mimeType) ? [toPendingTarget(item, idx)] : [],
        )
      : undefined;
    onPreviewAttachment?.({
      ...toPendingTarget(file, index),
      gallery: gallery && gallery.length > 1 ? gallery : undefined,
    });
  };

  // Files dragged anywhere over the conversation land in the composer.
  const addFilesRef = useRef(addFiles);
  addFilesRef.current = addFiles;
  const dropBlocked = enterprisePaused || !channelId || !api;
  useEffect(() => {
    const target = chatRootRef.current;
    if (!target) return;
    let dragDepth = 0;
    const reset = () => {
      dragDepth = 0;
      setDraggingFiles(false);
    };
    const onDragEnter = (event: DragEvent) => {
      if (dropBlocked || !fileDragContainsFiles(event.dataTransfer)) return;
      event.preventDefault();
      dragDepth += 1;
      setDraggingFiles(true);
    };
    const onDragOver = (event: DragEvent) => {
      if (dropBlocked || !fileDragContainsFiles(event.dataTransfer)) return;
      event.preventDefault();
      if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
    };
    const onDragLeave = (event: DragEvent) => {
      if (!fileDragContainsFiles(event.dataTransfer)) return;
      dragDepth = Math.max(0, dragDepth - 1);
      if (dragDepth === 0) reset();
    };
    const onDrop = (event: DragEvent) => {
      if (!fileDragContainsFiles(event.dataTransfer)) return;
      event.preventDefault();
      reset();
      if (dropBlocked) return;
      const files = Array.from(event.dataTransfer?.files ?? []);
      if (files.length > 0) void addFilesRef.current(files);
    };
    target.addEventListener("dragenter", onDragEnter);
    target.addEventListener("dragover", onDragOver);
    target.addEventListener("dragleave", onDragLeave);
    target.addEventListener("drop", onDrop);
    return () => {
      target.removeEventListener("dragenter", onDragEnter);
      target.removeEventListener("dragover", onDragOver);
      target.removeEventListener("dragleave", onDragLeave);
      target.removeEventListener("drop", onDrop);
      reset();
    };
  }, [dropBlocked]);

  const handleSend = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = draft.trim();
    if (
      !api ||
      !channelId ||
      pickingColleague ||
      (!trimmed && pendingFiles.length === 0) ||
      enterprisePaused ||
      sending
    ) {
      return;
    }
    const targetChannelId = channelId;
    const targetDraftScope = authScope;
    const targetDraftKey = draftKey;
    const targetDraftId = draftTargetId;
    const rawDraft = draft;
    const boundRecipient = canMentionColleague && intactColleague(draft, readChatDraft(authScope, draftKey)?.colleague);
    const recipient = boundRecipient ? { delegationRecipientId: boundRecipient.userId } : {};
    // Show the selected avatar immediately while the directory is still loading.
    if (boundRecipient && targetDraftId) setSentPerson({ target: targetDraftId, person: boundRecipient });
    const filesToSend = pendingFiles;
    const replyTarget = replyTo;
    const replyPreview: ReplyQuoteSnapshot | null = replyTarget
      ? {
          senderName: resolveSenderDisplayName(replyTarget),
          excerpt: buildReplyExcerpt(replyTarget),
          fullContent: getMessageCopyText(replyTarget).slice(0, 2000),
        }
      : null;
    setSending(true);
    setAttachError(null);
    forceScrollRef.current = true;
    maybeRefreshLocationOnSend(api, bridge);
    // Clear the composer and persisted draft for this bot/channel immediately on submit.
    clearChatDraft(targetDraftScope, targetDraftKey, { bridge });
    draftTextRef.current = "";
    replyToRef.current = null;
    pendingFilesRef.current = [];
    setDraft("");
    setReplyTo(null);
    setPendingFiles([]);
    setMentionQuery(null);
    setAwaitingReplyByChannel((prev) => ({
      ...prev,
      [targetChannelId]: { startedAt: Date.now(), lastBotMessageId: latestBotMessageId },
    }));
    try {
      if (sharedDurableSend) {
        await sharedDurableSend.enqueue({
          channelId: targetChannelId,
          content: trimmed,
          replyToId: replyTarget?.id ?? null,
          replyPreview,
          ...recipient,
          attachments: filesToSend,
        });
      } else if (localSchedulerRef.current) {
        await localSchedulerRef.current.enqueue({
          channelId: targetChannelId,
          content: trimmed,
          replyToId: replyTarget?.id ?? null,
          replyPreview,
          ...recipient,
          attachments: filesToSend,
        });
      } else {
        const created = await api.sendChannelMessage(targetChannelId, trimmed, replyTarget?.id ?? null, {
          replyPreview,
          ...recipient,
        });
        setLoadedDetail((prev) => ({
          authScope,
          snapshot:
            prev && prev.authScope === authScope && prev.snapshot.channelId === targetChannelId
              ? { ...prev.snapshot, messages: [...prev.snapshot.messages, created] }
              : { channelId: targetChannelId, messages: [created] },
        }));
        pollActivityNowRef.current?.();
        window.setTimeout(() => pollActivityNowRef.current?.(), 250);
      }
    } catch {
      clearAwaitingReply(targetChannelId);
      // Restore the draft to the original bot/channel if enqueue failed and no new draft was entered there.
      if (draftTargetRef.current.targetId === targetDraftId) {
        const nextText = draftTextRef.current === "" ? rawDraft : draftTextRef.current;
        const nextReply = replyToRef.current === null ? replyTarget : replyToRef.current;
        draftTextRef.current = nextText;
        replyToRef.current = nextReply;
        setDraft(nextText);
        setReplyTo(nextReply);
        writeChatDraft(
          targetDraftScope,
          targetDraftKey,
          { text: nextText, replyTo: nextReply, colleague: nextText === rawDraft ? selectedColleague : undefined },
          { bridge, immediate: true },
        );
        if (filesToSend.length > 0 && pendingFilesRef.current.length === 0) {
          updatePendingFiles(filesToSend);
        }
        setAttachError(t("durableQueueEnqueueFailed"));
      } else {
        if (!readChatDraft(targetDraftScope, targetDraftKey)) {
          writeChatDraft(
            targetDraftScope,
            targetDraftKey,
            { text: rawDraft, replyTo: replyTarget, colleague: selectedColleague },
            { bridge, immediate: true },
          );
        }
        if (
          filesToSend.length > 0 &&
          readChatDraftAttachments(targetDraftScope, targetDraftKey).length === 0
        ) {
          writeChatDraftAttachments(targetDraftScope, targetDraftKey, filesToSend, { bridge });
        }
      }
    } finally {
      setSending(false);
    }
  };

  const handleAnswerQuestion = async (messageId: string, value: string | string[]) => {
    if (!api || !channelId) return;
    const next = await api.answerQuestion(channelId, messageId, value);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const handleDismissQuestion = async (messageId: string) => {
    if (!api || !channelId) return;
    const next = await api.dismissQuestion(channelId, messageId);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const handleSubmitUserForm = async (messageId: string, values: Record<string, unknown>) => {
    if (!api || !channelId) return;
    const next = await api.submitUserForm(channelId, messageId, values);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const handleActOnExternalDraft = async (
    messageId: string,
    action: "save" | "send" | "cancel" | "refresh" | "approval",
    draft?: { from?: string; to: string[]; subject?: string; body: string },
  ) => {
    if (!api || !channelId) return;
    const { detail: next } = await api.actOnExternalDraft(channelId, messageId, action, draft);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const handleActOnIMessageSend = async (
    messageId: string,
    action: "send" | "allow" | "cancel" | "refresh",
  ) => {
    if (!api || !channelId || !api.actOnIMessageSend) return;
    const { detail: next } = await api.actOnIMessageSend(channelId, messageId, action);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const handleActOnComputerHandoff = async (
    msg: ChatMessage,
    action: "takeover" | "complete" | "skip",
  ) => {
    if (!api || !channelId) return;
    const targetBotId = msg.senderBotId ?? defaultBotId ?? null;
    if (api.actOnComputerHandoff && targetBotId) {
      const next = await api.actOnComputerHandoff(channelId, msg.id, targetBotId, action);
      setLoadedDetail({ authScope, snapshot: next });
      return;
    }
    await handleAnswerQuestion(msg.id, action === "skip" ? "skipped" : "resumed");
  };

  const handleSubmitSecret = async (messageId: string, payload: SecretSubmissionPayload) => {
    if (!api || !channelId) return;
    const next = await api.submitChannelSecret(channelId, messageId, payload);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const handleRefreshChannel = async () => {
    if (!api || !channelId) return;
    const next = await api.getChannelDetail(channelId);
    setLoadedDetail({ authScope, snapshot: next });
  };

  const renderMarkdown = (
    content: string,
    compact = false,
    options?: { richBlocks?: boolean; streaming?: boolean },
  ) => {
    if (renderRichContent) {
      return renderRichContent(content, compact, options);
    }
    return (
      <MarkdownText
        content={content}
        compact={compact}
        copyLabel={t("copy")}
        copiedLabel={t("copied")}
        animate={options?.streaming}
        streamTail={options?.streaming}
      />
    );
  };

  const renderUserMessage = (text: string, recipientId: unknown) => {
    const body = renderMarkdown(text, true, { richBlocks: false, streaming: false });
    if (!canMentionColleague) return body;
    const recent = sentPerson?.target === draftTargetId ? sentPerson.person : undefined;
    const contact = typeof recipientId === "string"
      ? delegationContacts?.get(recipientId) ?? (recent?.userId === recipientId ? recent : undefined)
      : undefined;
    const person = intactColleague(text, contact);
    if (!person && !taskIds(text).length) return body;
    return (
      <MessageReferences locale={locale} person={person} tasks={delegationTasks}>
        {body}
      </MessageReferences>
    );
  };

  // Live previews and the persisted messages that take them over share this bubble content.
  const renderStreamContent = (text: string, live: boolean, awaitingFinal = false) => (
    <SmoothStreamContent
      text={text}
      live={live}
      awaitingFinal={awaitingFinal}
      render={(content, streaming) =>
        renderMarkdown(content, false, { richBlocks: true, streaming })
      }
    />
  );

  // Older messages only carry the quoted message id; fill the header from the loaded transcript.
  const resolveQuotedReply = (msg: ChatMessage): ChatMessage["replyTo"] => {
    const quote = msg.replyTo;
    if (!quote) return null;
    if (quote.senderName && quote.excerpt) return quote;
    const target = transcriptMessages.find((m) => m.id === quote.id);
    if (!target) return quote.excerpt ? quote : null;
    return {
      id: quote.id,
      senderName: quote.senderName || resolveSenderDisplayName(target),
      excerpt: quote.excerpt || buildReplyExcerpt(target),
    };
  };

  const renderMessageRow = (
    msg: ChatMessage,
    options: {
      position: ReturnType<typeof messageGroupPosition>;
      gutter: "group" | "exchange" | null;
      interactive: boolean;
      entering?: boolean;
      /** React key override so a persisted message can take over its live preview's row. */
      rowKey?: string;
      /** Render through the streaming bubble content (message of a run streamed in this view). */
      streamed?: boolean;
      /** Ordered messages in the same conversation/exchange used to build the image gallery. */
      galleryMessages?: readonly ChatMessage[];
    },
  ) => {
    const isContextMenuOpen = options.interactive && contextMenu?.message.id === msg.id;
    const from = msg.senderKind === "user" ? "user" : msg.senderKind === "system" ? "system" : "assistant";
    const systemEvent = parseSystemTimelineEvent(msg);
    if (systemEvent) {
      if (systemEvent.kind === "identity_changed") {
        const targetBotId = msg.senderBotId ?? defaultBotId ?? null;
        const labelKey: AppMessageKey = systemEvent.restoredFromId
          ? "identityTimelineRestored"
          : systemEvent.source === "owner"
            ? "identityTimelineOwnerUpdated"
            : "identityTimelineBotUpdated";
        const label = translateVars(locale, labelKey, { count: systemEvent.charCount });
        return (
          <div
            key={options.rowKey ?? msg.id}
            className="bs-timeline-event"
            data-testid="chat-identity-changed-event"
          >
            <button
              type="button"
              disabled={!targetBotId}
              aria-label={label}
              title={label}
              onClick={() => {
                if (!targetBotId) return;
                setIdentityChangeEvent({
                  botId: targetBotId,
                  revisionId: systemEvent.revisionId,
                  previousRevisionId: systemEvent.previousRevisionId,
                  source: systemEvent.source,
                  charCount: systemEvent.charCount,
                  restoredFromId: systemEvent.restoredFromId,
                });
              }}
              className="bs-timeline-event-item"
            >
              <History size={13} strokeWidth={1.7} className="shrink-0 opacity-75" />
              <span className="truncate">{label}</span>
            </button>
          </div>
        );
      }
      if (systemEvent.kind === "automation_changed") {
        const routineName = systemEvent.automationName || t("automationTimelineUnnamed");
        const actionKeyMap: Record<typeof systemEvent.action, AppMessageKey> = {
          created: "automationTimelineCreated",
          updated: "automationTimelineUpdated",
          deleted: "automationTimelineDeleted",
          enabled: "automationTimelineEnabled",
          disabled: "automationTimelineDisabled",
          unknown: "automationTimelineGeneric",
        };
        const label =
          systemEvent.action === "unknown"
            ? t("automationTimelineGeneric")
            : translateVars(locale, actionKeyMap[systemEvent.action], { name: routineName });
        const canOpen = Boolean(
          systemEvent.automationId && systemEvent.action !== "deleted" && onOpenRoutine,
        );
        return (
          <div
            key={options.rowKey ?? msg.id}
            className="bs-timeline-event"
            data-testid="chat-automation-changed-event"
          >
            {canOpen ? (
              <button
                type="button"
                aria-label={label}
                title={label}
                onClick={() => onOpenRoutine?.(systemEvent.automationId!)}
                className="bs-timeline-event-item"
              >
                <Clock size={13} strokeWidth={1.7} className="shrink-0 opacity-75" />
                <span className="truncate">{label}</span>
              </button>
            ) : (
              <div className="bs-timeline-event-item" title={label}>
                <Clock size={13} strokeWidth={1.7} className="shrink-0 opacity-75" />
                <span className="truncate">{label}</span>
              </div>
            )}
          </div>
        );
      }
      if (systemEvent.kind === "name_changed") {
        const label =
          systemEvent.from && systemEvent.to
            ? translateVars(locale, "nameTimelineChanged", {
                from: systemEvent.from,
                to: systemEvent.to,
              })
            : systemEvent.to
              ? translateVars(locale, "nameTimelineSet", { to: systemEvent.to })
              : null;
        if (!label) return null;
        return (
          <div
            key={options.rowKey ?? msg.id}
            className="bs-timeline-event"
            data-testid="chat-name-changed-event"
          >
            <div className="bs-timeline-event-item" title={label}>
              <Pencil size={12} strokeWidth={1.7} className="shrink-0 opacity-75" />
              <span className="truncate">{label}</span>
            </div>
          </div>
        );
      }
      if (systemEvent.kind === "routine_triggered") {
        const expanded = Boolean(expandedRoutineTriggerIds[msg.id]);
        const title = systemEvent.routineName
          ? translateVars(locale, "routineTriggerTimeline", { name: systemEvent.routineName })
          : t("routineTriggerTimelineUnnamed");
        const canTogglePrompt = Boolean(systemEvent.prompt);
        const canOpenRoutine = Boolean(systemEvent.routineId && onOpenRoutine);
        const interactive = canTogglePrompt || canOpenRoutine;
        return (
          <div
            key={options.rowKey ?? msg.id}
            className="bs-timeline-event"
            data-testid="chat-routine-trigger-event"
          >
            {interactive ? (
              <button
                type="button"
                aria-expanded={canTogglePrompt ? expanded : undefined}
                aria-label={title}
                title={title}
                onClick={() => {
                  if (canTogglePrompt) {
                    setExpandedRoutineTriggerIds((prev) => ({
                      ...prev,
                      [msg.id]: !prev[msg.id],
                    }));
                  } else if (canOpenRoutine) {
                    onOpenRoutine?.(systemEvent.routineId!);
                  }
                }}
                className="bs-timeline-event-item"
              >
                <Clock size={13} strokeWidth={1.7} className="shrink-0 opacity-75" />
                <span className="truncate">{title}</span>
              </button>
            ) : (
              <div className="bs-timeline-event-item" title={title}>
                <Clock size={13} strokeWidth={1.7} className="shrink-0 opacity-75" />
                <span className="truncate">{title}</span>
              </div>
            )}
            {expanded && systemEvent.prompt && (
              <div className="w-full max-w-[min(88%,640px)] rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3.5 py-2.5 text-caption text-[var(--text-secondary)] whitespace-pre-wrap break-words">
                {systemEvent.prompt}
              </div>
            )}
          </div>
        );
      }
      if (!systemEvent.fallbackText) return null;
      return (
        <div
          key={options.rowKey ?? msg.id}
          className="bs-timeline-event"
          data-testid="chat-system-event"
        >
          <div className="bs-timeline-event-item" title={systemEvent.fallbackText}>
            <span className="truncate">{systemEvent.fallbackText}</span>
          </div>
        </div>
      );
    }
    const sender = resolveBotForMessage(msg);
    const senderDisplayName = resolveSenderDisplayName(msg);
    const quoted = resolveQuotedReply(msg);
    const hasAttachments = Boolean(msg.attachments && msg.attachments.length > 0);
    const handleOpenAttachment = onPreviewAttachment
      ? (att: NonNullable<ChatMessage["attachments"]>[number]) => {
          const isImage = isImageAttachment(att.name, att.mimeType);
          if (!isImage) {
            onPreviewAttachment({
              onReply: options.interactive ? () => handleReplyMessage(msg) : undefined,
              id: att.id,
              assetSha256: att.sha256,
              name: att.name,
              mimeType: att.mimeType,
              sizeLabel: formatByteSize(att.byteSize),
              url: att.url,
              bytes: att.bytes,
              textContent: att.previewText,
            });
            return;
          }
          const toImageTarget = (
            sourceMsg: ChatMessage,
            file: NonNullable<ChatMessage["attachments"]>[number],
            fileIndex: number,
          ): PreviewDocumentTarget => ({
            id: `${sourceMsg.id}:${fileIndex}:${file.id}`,
            assetSha256: file.sha256,
            name: file.name,
            mimeType: file.mimeType,
            sizeLabel: formatByteSize(file.byteSize),
            url: file.url,
            bytes: file.bytes,
            textContent: file.previewText,
            onReply: options.interactive ? () => handleReplyMessage(sourceMsg) : undefined,
          });
          const attIndex = Math.max(0, msg.attachments?.indexOf(att) ?? 0);
          const activeTarget = toImageTarget(msg, att, attIndex);
          const sourceMessages = options.galleryMessages ?? [msg];
          const gallery = sourceMessages.flatMap((sourceMsg) =>
            (sourceMsg.attachments ?? []).flatMap((file, fileIndex) =>
              isImageAttachment(file.name, file.mimeType)
                ? [toImageTarget(sourceMsg, file, fileIndex)]
                : [],
            ),
          );
          if (!gallery.some((item) => item.id === activeTarget.id)) {
            gallery.push(activeTarget);
          }
          onPreviewAttachment({
            ...activeTarget,
            gallery: gallery.length > 1 ? gallery : undefined,
          });
        }
      : undefined;
    const hasPresentation = Boolean(
      msg.senderKind === "bot" && msg.presentation && renderPresentation,
    );
    const showDesktopJob = Boolean(
      options.interactive && msg.senderKind === "bot" && api && msg.metadata?.desktopJob != null,
    );
    const delegationChat = options.interactive && isEnterprise && channelKind === "bot_dm" &&
      msg.senderKind === "bot" && msg.senderBotId === defaultBotId && api
      ? msg.metadata?.delegationChat : null;
    const isStandaloneBotTemplate = Boolean(msg.card?.kind === "bot_template");
    const caption = msg.card && isCardCaption(msg.card, msg.content)
      ? ""
      : attachmentCaption(msg.content, msg.attachments);
    const hasBubble =
      hasPresentation || (!delegationChat && !showDesktopJob && !isStandaloneBotTemplate && Boolean(caption));
    const attachments =
      hasAttachments && !hasBubble ? (
        <MessageAttachments
          api={api}
          attachments={msg.attachments!}
          labels={attachmentLabels}
          onOpen={handleOpenAttachment}
        />
      ) : null;
    const renderAttachmentsWithBubble =
      hasAttachments && hasBubble
        ? (renderBubble: (media?: ReactNode) => ReactNode) => (
            <MessageAttachments
              api={api}
              attachments={msg.attachments!}
              labels={attachmentLabels}
              onOpen={handleOpenAttachment}
              role={from}
              renderBubble={renderBubble}
            />
          )
        : undefined;
    const reactions = parseMessageReactions(msg.metadata, currentUserId);
    const canReact = Boolean(
      options.interactive &&
        api?.toggleMessageReaction &&
        !enterprisePaused &&
        isReactionSupportedForMessage(msg),
    );
    const hasDesktopJobFooter = Boolean(showDesktopJob && api && msg.metadata?.desktopJob != null);
    const hasCardFooter = Boolean(msg.card);
    const externalSource = msg.senderKind === "user" ? externalSourceOf(msg.metadata) : null;
    const externalDelivery = msg.senderKind === "bot" ? externalDeliveryOf(msg.metadata) : null;
    const hasReadReceiptFooter = Boolean(msg.senderKind === "user" && msg.readReceipt);
    const hasReactionsFooter = reactions.length > 0;
    const hasFooter =
      Boolean(delegationChat) ||
      hasDesktopJobFooter ||
      hasCardFooter ||
      Boolean(externalSource) ||
      Boolean(externalDelivery) ||
      hasReadReceiptFooter ||
      hasReactionsFooter;
    if (!hasBubble && !hasAttachments && !hasFooter && !quoted) {
      return null;
    }
    const assistantTimeLabel =
      from === "assistant" && options.interactive && msg.createdAt
        ? formatMessageTime(msg.createdAt, locale)
        : "";
    const assistantTimestamp = assistantTimeLabel
      ? {
          createdAt: msg.createdAt,
          label: assistantTimeLabel,
          title: formatMessageFullDateTime(msg.createdAt, locale) || undefined,
        }
      : null;
    const copyActionBtn = (
      <button
        type="button"
        className="bs-message-action"
        aria-label={t("copy")}
        title={t("copy")}
        onClick={() => void handleCopyMessage(msg)}
      >
        <Copy strokeWidth={1.75} />
      </button>
    );
    const replyActionBtn = !enterprisePaused ? (
      <button
        type="button"
        className="bs-message-action"
        aria-label={t("chatQuoteBtn")}
        title={t("chatReplyAction")}
        onClick={() => handleReplyMessage(msg)}
      >
        <Reply strokeWidth={1.75} />
      </button>
    ) : null;
    const reactActionBtn = canReact ? (
      <ReactionPickerTrigger
        locale={locale}
        onSelect={(emoji) => void handleToggleReaction(msg, emoji)}
      />
    ) : null;
    return (
      <MessageBubbleRow
        key={options.rowKey ?? msg.id}
        from={from}
        groupPosition={options.position}
        gutter={
          options.gutter && msg.senderKind === "bot"
            ? { kind: options.gutter, bot: sender, name: senderDisplayName }
            : null
        }
        entering={options.entering}
        data-testid={`chat-message-${msg.id}`}
        data-sender-kind={msg.senderKind === "user" ? "user" : "bot"}
        data-context-menu-open={isContextMenuOpen ? "true" : undefined}
        className={msg.senderKind === "user" ? undefined : "bs-chat-bot-message"}
        onContextMenu={
          options.interactive ? (event) => handleOpenMessageContextMenu(event, msg) : undefined
        }
        header={
          quoted ? (
            <div className="bs-message-reply-preview" style={{ alignSelf: from === "user" ? "flex-end" : "flex-start" }}>
              <Reply className="size-3 shrink-0" />
              {quoted.senderName ? (
                <span className="shrink-0 font-medium">{quoted.senderName}</span>
              ) : null}
              <span className="truncate">{quoted.excerpt}</span>
            </div>
          ) : null
        }
        attachments={attachments}
        renderAttachmentsWithBubble={renderAttachmentsWithBubble}
        bubble={
          hasBubble ? (
          <>
            {msg.senderKind === "bot" && msg.presentation && renderPresentation ? (
              renderPresentation(msg.presentation)
            ) : msg.senderKind === "user" && options.interactive ? (
              renderUserMessage(caption, msg.metadata?.delegationRecipientId)
            ) : options.streamed ? (
              renderStreamContent(caption, false)
            ) : (
              caption &&
              renderMarkdown(caption, msg.senderKind === "user", {
                richBlocks: msg.senderKind === "bot",
                streaming: false,
              })
            )}
          </>
          ) : null
        }
        timestamp={assistantTimestamp}
        actions={
          options.interactive ? (
            from === "assistant" ? (
              <>
                {copyActionBtn}
                {replyActionBtn}
                {reactActionBtn}
              </>
            ) : (
              <>
                {reactActionBtn}
                {replyActionBtn}
                {copyActionBtn}
              </>
            )
          ) : null
        }
        footer={
          hasFooter ? (
            <>
              {delegationChat != null && api && (
                <DelegationChatCard
                  key={msg.id}
                  data={delegationChat}
                  contacts={delegationContacts}
                  messageId={msg.id}
                  api={api}
                  locale={locale}
                  paused={enterprisePaused}
                  onReply={() => handleReplyMessage(msg)}
                  refresh={() => setLocalRefreshSeq((n) => n + 1)}
                />
              )}
              {hasDesktopJobFooter && api && msg.metadata?.desktopJob != null && (
                <div className="w-full" style={{ maxWidth: "min(100%, 640px)" }}>
                  <DesktopJobCard
                    request={msg.metadata.desktopJob}
                    sequence={msg.sequence}
                    messageId={msg.id}
                    locale={locale}
                    api={api}
                    refresh={() => setLocalRefreshSeq((n) => n + 1)}
                  />
                </div>
              )}
              {hasCardFooter && msg.card && (
                <div className="w-full" style={{ maxWidth: "min(100%, 640px)" }}>
                  <Suspense fallback={null}>
                    <LazyChatCardRenderer
                      card={msg.card}
                      locale={locale}
                      disabled={enterprisePaused || !options.interactive}
                      api={api}
                      messageCreatedAt={msg.createdAt}
                      isEnterprise={isEnterprise}
                      onAnswerQuestion={(value) => handleAnswerQuestion(msg.id, value)}
                      onDismissQuestion={() => handleDismissQuestion(msg.id)}
                      onSubmitUserForm={(values) => handleSubmitUserForm(msg.id, values)}
                      onActOnExternalDraft={(action, draft) =>
                        handleActOnExternalDraft(msg.id, action, draft)
                      }
                      onActOnIMessageSend={(action) =>
                        handleActOnIMessageSend(msg.id, action)
                      }
                      onActOnComputerHandoff={(action) =>
                        handleActOnComputerHandoff(msg, action)
                      }
                      onActOnPluginWrite={(action, approvalId) =>
                        handleActOnPluginWrite(action, approvalId)
                      }
                      onActOnCredentialApproval={(action, approvalId, opts) =>
                        handleActOnCredentialApproval(action, approvalId, opts)
                      }
                      onSubmitSecret={(payload) => handleSubmitSecret(msg.id, payload)}
                      onRefreshCard={handleRefreshChannel}
                      onOpenBot={handleSelectBot}
                      onOpenOutcome={onOpenOutcome}
                      onRefreshWorkspace={handleRefreshWorkspace}
                    />
                  </Suspense>
                </div>
              )}
              {externalDelivery && (
                <ExternalDeliveryStatus state={externalDelivery} locale={locale} />
              )}
              {externalSource && (
                <ExternalSourceBadge platform={externalSource} locale={locale} />
              )}
              {hasReactionsFooter && (
                <MessageReactions
                  reactions={reactions}
                  align={from === "user" ? "right" : "left"}
                  disabled={!canReact}
                  onToggle={
                    canReact ? (emoji) => void handleToggleReaction(msg, emoji) : undefined
                  }
                />
              )}
              {hasReadReceiptFooter && (
                <div className="flex items-center gap-1 pr-2.5 text-micro text-[var(--text-tertiary)]">
                  <CheckCheck className="w-3.5 h-3.5" strokeWidth={1.75} />
                </div>
              )}
            </>
          ) : null
        }
      />
    );
  };

  const exchangeMessages = exchange
    ? selectA2AExchangeMessages(transcriptMessages, exchange.peerId).map((m) => ({
        ...m,
        metadata: null,
      }))
    : [];
  const exchangeSelf = defaultBotId ? botsById.get(defaultBotId) : undefined;
  const exchangePeer = exchange ? botsById.get(exchange.peerId) : undefined;
  const exchangePeerName =
    exchangePeer?.name ??
    (exchange
      ? transcriptMessages
          .map((m) => a2aProjectionFor(m))
          .find((p) => p?.peerId === exchange.peerId)?.peerName
      : null) ??
    t("a2aAgentFallback");
  const exchangeSelfName = exchangeSelf?.name ?? channelTitle;

  const composerPlaceholder = enterprisePaused
      ? t("composerEnterprisePausedPlaceholder")
      : pendingFiles.length > 0
        ? t("composerAttachmentPlaceholder")
        : channelKind === "bot_side_chat"
          ? tv("composerSideChatPlaceholder", {
              name: emptyStateBot?.name ?? channelTitle,
            })
          : `${t("composerSendToPrefix")} ${channelTitle} ${t("composerSendToSuffix")}${canMentionColleague ? t("mentionColleaguePlaceholder") : ""}`;

  return (
    <div
      ref={chatRootRef}
      className="flex-1 min-h-0 flex flex-col relative"
      data-chat-drop-target=""
      data-drag-over={draggingFiles ? "true" : undefined}
    >
      {canShowLiveVoice && channelId && liveVoicePrimaryBot && (
        <div className="absolute top-[calc(var(--bs-titlebar-center)-18px)] right-4 z-[calc(var(--z-sticky)+1)]">
          <LiveVoiceLayer
            key={channelId}
            api={api}
            bot={liveVoicePrimaryBot}
            bots={isGroupChat ? bots : [liveVoicePrimaryBot]}
            channelId={channelId}
            group={isGroupChat}
            locale={locale}
            isEnterprise={isEnterprise}
            refreshSeq={refreshSeq}
          />
        </div>
      )}
      {draggingFiles && (
        <div aria-hidden="true" className="bs-chat-drop-overlay" data-chat-drop-overlay="">
          <div className="bs-chat-drop-overlay-label">{t("chatDropFilesHint")}</div>
        </div>
      )}
      {/* Multi-Bot Relay & Branch Stop Bar */}
      {activeDetail?.relay && (
        <div className="px-5 pt-3">
          <div className="max-w-[var(--bs-chat-max,760px)] mx-auto rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2.5 min-w-0">
              <StatusDot tone={activeDetail.relay.active ? "success" : "neutral"} pulse={activeDetail.relay.active} />
              <div className="min-w-0">
                <div className="text-body-sm font-medium text-[var(--text-primary)] flex items-center gap-2">
                  <Users className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                  <span>
                    {activeDetail.relay.active
                      ? `${t("chatRelayActive")}${activeDetail.relay.currentBotName}`
                      : t("chatRelayStopped")}
                  </span>
                </div>
                <div className="text-micro text-[var(--text-tertiary)] truncate">
                  {activeDetail.relay.queue.join(" → ")}
                </div>
              </div>
            </div>
            {activeDetail.relay.active && (
              <Button
                variant="danger"
                size="xs"
                leftIcon={<OctagonX strokeWidth={1.75} />}
                onClick={() => void handleStopRelay()}
              >
                {t("chatStopBranchBtn")}
              </Button>
            )}
          </div>
        </div>
      )}

      {/* Message Stream (full-bleed to bottom so text glides directly under floating liquid-glass composer) */}
      <div
        ref={setScrollContainer}
        data-testid="chat-message-stream"
        className="flex-1 min-h-0 overflow-x-hidden overflow-y-auto overscroll-contain px-5 pt-14 pb-28 bs-scroll-fade-top"
        style={composerDockHeight ? { paddingBottom: composerDockHeight + 24 } : undefined}
        onScroll={() => {
          stickToBottom.onScroll();
          if (contextMenu) setContextMenu(null);
        }}
      >
        <div ref={stickToBottom.contentRef} data-chat-column="" className="max-w-[var(--bs-chat-max,760px)] mx-auto space-y-5">
          {/* Group Goal & Group Tasks Board */}
          {activeDetail?.groupGoal && (
            <Card accentStripe="info" className="p-4 space-y-3" data-testid="group-goal-board">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-h3 text-[var(--text-primary)]">
                  <Target className="w-4 h-4 text-[var(--status-info-fg)]" strokeWidth={1.75} />
                  <span>
                    {t("chatGroupGoalPrefix")}
                    {activeDetail.groupGoal.title}
                  </span>
                </div>
                <Badge tone="info">{activeDetail.groupGoal.progressPercent}%</Badge>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                {activeDetail.groupGoal.tasks.map((task) => (
                  <div
                    key={task.id}
                    className="p-2.5 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-1"
                  >
                    <div className="text-body-sm font-medium text-[var(--text-primary)]">
                      {task.title}
                    </div>
                    <div className="flex items-center justify-between text-micro text-[var(--text-tertiary)]">
                      <span>@{task.assigneeBot}</span>
                      <Badge
                        size="sm"
                        tone={
                          task.status === "done"
                            ? "success"
                            : task.status === "in_progress"
                              ? "info"
                              : "neutral"
                        }
                      >
                        {task.status}
                      </Badge>
                    </div>
                  </div>
                ))}
              </div>
              {activeDetail.relay?.subagents && activeDetail.relay.subagents.length > 0 && (
                <div className="flex flex-wrap gap-1.5 pt-1 border-t border-[var(--border-hairline)]">
                  {activeDetail.relay.subagents.map((sub) => (
                    <Badge
                      key={sub.id}
                      size="sm"
                      tone={sub.status === "done" ? "success" : "info"}
                      dot
                      pulse={sub.status === "running"}
                    >
                      Subagent · {sub.label}
                    </Badge>
                  ))}
                </div>
              )}
            </Card>
          )}

          {/* Conversation transcript (bubbles, A2A rows, streaming previews, thinking slot) */}
          {isHistoryLoading ? (
            <ChatLoadingState label={t("chatLoading")} />
          ) : timeline.length > 0 || thinkingMounted || inFlightQueue.length > 0 || streamPreviews.length > 0 ? (
            <div
              className="bs-transcript"
              data-testid="chat-transcript"
              data-virtualized={virtualWindow.active ? "true" : undefined}
              data-virtual-total={virtualWindow.active ? timeline.length : undefined}
              data-virtual-rendered={
                virtualWindow.active ? virtualWindow.end - virtualWindow.start : undefined
              }
            >
              {virtualWindow.active && virtualWindow.padTop > 0 ? (
                <div
                  style={{ height: virtualWindow.padTop }}
                  aria-hidden="true"
                  data-virtual-pad="top"
                />
              ) : null}
              {[
              ...timeline
                .slice(virtualWindow.start, virtualWindow.end)
                .map((entry, offset) => {
                const index = virtualWindow.start + offset;
                const streamedRun = entry.type === "message" ? streamedRunOf(entry.message) : null;
                const rowKey = streamedRun ? `run:${streamedRun}` : entry.id;
                const rowBody = (
                <>
                  {shouldShowIdleGapTimestamp(timeline[index - 1]?.createdAt, entry.createdAt) && (
                    <IdleGapTimestamp
                      createdAt={entry.createdAt}
                      first={index === 0}
                      label={formatIdleGapTimestamp(entry.createdAt, locale, {
                        today: t("timestampToday"),
                        yesterday: t("timestampYesterday"),
                      })}
                    />
                  )}
                  {entry.type === "stopped" ? (
                    <div className="py-2 text-center text-body-sm text-[var(--text-tertiary)]">
                      {t("chatStoppedByYou")}
                    </div>
                  ) : entry.type === "voice" ? (
                    <VoiceConversationCard
                      botName={
                        (defaultBotId ? botsById.get(defaultBotId)?.name : undefined) ??
                        channelTitle
                      }
                      botsById={botsById}
                      messages={entry.messages}
                      locale={locale}
                    />
                  ) : entry.type === "a2a" ? (
                    <A2AActivityRow
                      count={entry.messages.length}
                      direction={entry.direction}
                      peer={entry.peerId ? botsById.get(entry.peerId) : undefined}
                      peerName={entry.peerName ?? t("a2aAnotherAgent")}
                      onOpen={
                        entry.peerId
                          ? () => setExchange({ peerId: entry.peerId as string, phase: "entering" })
                          : undefined
                      }
                      labels={{
                        from: t("a2aMessageFrom"),
                        messaged: t("a2aMessaged"),
                        messagesWith: tv("a2aMessagesWith", { count: entry.messages.length }),
                        open: tv("a2aOpenExchange", {
                          name:
                            (entry.peerId ? botsById.get(entry.peerId)?.name : undefined) ??
                            entry.peerName ??
                            t("a2aAnotherAgent"),
                        }),
                      }}
                    />
                  ) : (
                    renderMessageRow(entry.message, {
                      position: appendThinkingIndicatorToGroup(
                        messageGroupPosition(mainMessages, mainIndexById.get(entry.message.id) ?? -1),
                        (!isGroupChat &&
                          thinkingMounted &&
                          index === timeline.length - 1 &&
                          entry.message.senderKind === "bot" &&
                          (!entry.message.senderBotId ||
                            !thinkingBot ||
                            entry.message.senderBotId === thinkingBot.id)) ||
                          (previewSeam && entry.message.id === lastMainMessage?.id),
                      ),
                      gutter: isGroupChat ? "group" : null,
                      interactive: true,
                      galleryMessages: mainMessages,
                      rowKey: streamedRun ? `run-row:${streamedRun}` : undefined,
                      streamed: Boolean(streamedRun),
                      entering:
                        !streamedRun &&
                        seenMessagesRef.current.channelId === channelId &&
                        !seenMessagesRef.current.ids.has(entry.message.id) &&
                        !(
                          entry.message.nonce &&
                          seenMessagesRef.current.ids.has(`nonce:${entry.message.nonce}`)
                        ),
                    })
                  )}
                </>
                );
                return virtualWindow.active ? (
                  <div
                    key={rowKey}
                    ref={virtualWindow.measureRef(rowKey, index)}
                    data-virtual-index={index}
                  >
                    {rowBody}
                  </div>
                ) : (
                  <Fragment key={rowKey}>{rowBody}</Fragment>
                );
              }),
              virtualWindow.active && virtualWindow.padBottom > 0 ? (
                <div
                  key="virtual-pad-bottom"
                  style={{ height: virtualWindow.padBottom }}
                  aria-hidden="true"
                  data-virtual-pad="bottom"
                />
              ) : null,
              ...inFlightQueue.map((entry) => (
                <MessageBubbleRow
                  key={`pending-${entry.nonce}`}
                  from="user"
                  groupPosition="single"
                  entering
                  data-testid={`chat-pending-${entry.nonce}`}
                  data-pending=""
                  aria-busy
                  className="bs-message-pending"
                  attachments={
                    entry.attachments.length > 0 ? (
                      <PendingMessageAttachments attachments={entry.attachments} />
                    ) : undefined
                  }
                  bubble={attachmentCaption(entry.content, entry.attachments)
                    ? renderUserMessage(entry.content, entry.delegationRecipientId) : null}
                  status={
                    <span
                      className="bs-delivery-sending"
                      data-testid={`chat-pending-spinner-${entry.nonce}`}
                    >
                      <Spinner
                        size={14}
                        label={
                          entry.status === "uploading"
                            ? t("durableQueueUploading")
                            : t("durableQueueSending")
                        }
                      />
                    </span>
                  }
                />
              )),
              ...visiblePreviews.map((preview, previewIndex) => {
                const previewBot = previewBotFor(preview);
                const leading = previewIndex === 0 && inFlightQueue.length === 0;
                const previewBody = (
                  <>
                    {leading && previewGapTimestamp && (
                      <IdleGapTimestamp
                        createdAt={previewGapTimestamp}
                        first={timeline.length === 0}
                        label={formatIdleGapTimestamp(previewGapTimestamp, locale, {
                          today: t("timestampToday"),
                          yesterday: t("timestampYesterday"),
                        })}
                      />
                    )}
                    <MessageBubbleRow
                      key={`run-row:${preview.runId}`}
                      from="assistant"
                      groupPosition={leading && previewSeam ? "last" : "single"}
                      gutter={
                        isGroupChat
                          ? {
                              kind: "group",
                              bot: previewBot,
                              name: previewBot?.name ?? channelTitle,
                            }
                          : null
                      }
                      entering
                      data-testid="chat-streaming-preview"
                      data-run-id={preview.runId}
                      data-streaming="true"
                      className="bs-chat-bot-message"
                      bubble={
                        <>
                          {renderStreamContent(
                            preview.text,
                            !preview.awaitingDelivery,
                            Boolean(preview.awaitingDelivery),
                          )}
                          {null}
                        </>
                      }
                    />
                  </>
                );
                return virtualWindow.active ? (
                  <div key={`run:${preview.runId}`}>{previewBody}</div>
                ) : (
                  <Fragment key={`run:${preview.runId}`}>{previewBody}</Fragment>
                );
              }),
              ]}
              {thinkingMounted &&
                !(thinkingBot?.id && streamingBotIds.has(thinkingBot.id)) &&
                !(streamPreviews.length > 0 && !isGroupChat) && (
                <BotThinkingSlot
                  bot={thinkingBot}
                  phase={thinkingPhase}
                  text={heldThinking.current.text}
                  group={isGroupChat}
                  groupStart={
                    isGroupChat && mainMessages.length > 0 && mainMessages.at(-1)?.senderKind !== "bot"
                  }
                  groupActivity={
                    groupActivity ? { ...groupActivity, text: heldThinking.current.text } : undefined
                  }
                  openLabel={t("alogOpenHint")}
                  onOpen={
                    onOpenActivity
                      ? () => {
                          const run =
                            activityRuns.find((r) => r.status === "running") ?? activityRuns[0];
                          const botId = run?.botId ?? heldThinking.current.botId;
                          if (botId) onOpenActivity({ botId, runId: run?.runId ?? null });
                        }
                      : undefined
                  }
                />
              )}
            </div>
          ) : (
            <ChatEmptyState
              variant={channelKind === "bot_side_chat" ? "side_chat" : "default"}
              badgeLabel={
                channelKind === "bot_side_chat" ? t("inspectorSideChatsTitle") : undefined
              }
              bot={isGroupChat ? null : emptyStateBot}
              title={
                channelKind === "bot_side_chat"
                  ? t("chatEmptySideChatTitle")
                  : isGroupChat
                    ? channelTitle
                    : (emptyStateBot?.name ?? channelTitle)
              }
              subtitle={
                isGroupChat || channelKind === "bot_side_chat"
                  ? null
                  : (emptyStateBot?.title ?? emptyStateBot?.description ?? null)
              }
              hint={
                channelKind === "bot_side_chat"
                  ? t("chatEmptySideChatHint")
                  : isGroupChat
                    ? t("chatEmptyGroupHint")
                    : tv("chatEmptyDmHint", { name: emptyStateBot?.name ?? channelTitle })
              }
              starters={
                isGroupChat || enterprisePaused
                  ? []
                  : channelKind === "bot_side_chat"
                    ? [
                        t("chatEmptySideChatStarterDetail"),
                        t("chatEmptySideChatStarterDraft"),
                        t("chatEmptySideChatStarterCheck"),
                      ]
                    : [
                        t("chatEmptyStarterHello"),
                        t("chatEmptyStarterAbilities"),
                        t("chatEmptyStarterTask"),
                      ]
              }
              onStarter={(text) => {
                updateDraft(text);
                window.requestAnimationFrame(() => composerInputRef.current?.focus());
              }}
            />
          )}

          {/* Offline durable send queue: compact liquid-glass pills, right-aligned like outgoing messages */}
          {channelPendingQueue.length > 0 && (
            <div className="bs-send-queue" data-testid="durable-send-queue-list">
              {channelPendingQueue.map((entry) => {
                const busy = entry.status === "uploading" || entry.status === "sending";
                const statusLabel =
                  entry.status === "uploading"
                    ? t("durableQueueUploading")
                    : entry.status === "sending"
                      ? t("durableQueueSending")
                      : entry.status === "permanent_error"
                        ? t("durableQueuePermanentError")
                        : t("durableQueueFailed");
                const preview = [
                  entry.content,
                  entry.attachments.length > 0
                    ? `(${entry.attachments.map((a) => a.name).join(", ")})`
                    : "",
                ]
                  .filter(Boolean)
                  .join(" ");
                return (
                  <div
                    key={entry.nonce}
                    className="bs-send-queue-pill"
                    data-tone={entry.status === "permanent_error" ? "danger" : busy ? "info" : "warning"}
                    data-testid={`durable-send-queue-item-${entry.nonce}`}
                    role="status"
                  >
                    {busy ? (
                      <Spinner size={12} />
                    ) : (
                      <span className="bs-send-queue-dot" aria-hidden="true" />
                    )}
                    <span className="sr-only">{t("durableQueuePendingPrefix")}</span>
                    <span className="bs-send-queue-status">{statusLabel}</span>
                    {preview && (
                      <span className="bs-send-queue-text" title={preview}>
                        {preview}
                      </span>
                    )}
                    <span className="bs-send-queue-actions">
                      {entry.status !== "permanent_error" && (
                        <button
                          type="button"
                          className="bs-send-queue-action"
                          aria-label={t("durableQueueRetryBtn")}
                          title={t("durableQueueRetryBtn")}
                          disabled={busy}
                          onClick={() =>
                            void (
                              sharedDurableSend?.retryNow(entry.nonce) ??
                              localSchedulerRef.current?.retryNow(entry.nonce)
                            )
                          }
                        >
                          <RefreshCw strokeWidth={2} />
                        </button>
                      )}
                      <button
                        type="button"
                        className="bs-send-queue-action"
                        data-danger=""
                        aria-label={t("durableQueueDiscardBtn")}
                        title={t("durableQueueDiscardBtn")}
                        onClick={() =>
                          void (
                            sharedDurableSend?.discard(entry.nonce) ??
                            localSchedulerRef.current?.discard(entry.nonce)
                          )
                        }
                      >
                        <X strokeWidth={2} />
                      </button>
                    </span>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Floating Liquid Glass Composer overlaid above conversation text */}
      <form
        ref={attachComposerForm}
        onSubmit={(e) => void handleSend(e)}
        className="bs-chat-composer-dock space-y-2"
      >
        {stop.notice}
        {attachError && (
          <div className="max-w-[var(--bs-chat-max,760px)] mx-auto pointer-events-auto">
            <Banner tone="danger" icon={<AlertTriangle strokeWidth={1.75} />}>
              {attachError}
            </Banner>
          </div>
        )}
        {aboveComposerBar}

        <div className="max-w-[var(--bs-chat-max,760px)] mx-auto bs-composer-glass px-3.5 py-2 space-y-2">
          {mentionQuery !== null && (mentionQuery.trigger === "@" || pickingColleague) && (
            <div
              ref={mentionPopoverRef}
              data-testid="composer-mention-popover"
              className={pickingColleague ? "bs-mention-popover bs-colleague-picker" : "bs-mention-popover bs-glass-overlay"}
              onBlur={handleMentionBlur}
              onMouseDown={(event) => {
                if (!(event.target instanceof HTMLInputElement)) event.preventDefault();
              }}
            >
              {pickingColleague && (
                <div className="shrink-0 px-2 pt-2">
                  <SearchInput
                    aria-label={t("mentionColleagueHint")}
                    aria-controls={mentionListId}
                    aria-activedescendant={activeOptionId}
                    placeholder={t("mentionColleagueHint")}
                    shortcutHint=""
                    value={mentionQuery.query}
                    onChange={(event) => changeColleagueSearch(event.target.value)}
                    onClear={() => changeColleagueSearch("")}
                    clearLabel={t("mentionColleagueClear")}
                    onKeyDown={handleComposerKeyDown}
                  />
                </div>
              )}
              <div
                id={mentionListId}
                ref={mentionListRef}
                role="listbox"
                aria-label={t(pickingColleague ? "mentionColleagues" : "mentionSuggestionsLabel")}
                className="bs-mention-results"
              >
                {loadingMembers || (pickingColleague && (!picker || (picker.directoryPending && !filteredMentions.length))) ? (
                  <div className="px-3 py-2.5 text-body-sm text-[var(--text-tertiary)]">{t("loading")}</div>
                ) : filteredMentions.length === 0 ? (
                  <div className="px-3 py-2.5 space-y-0.5">
                    <div className="text-body-sm text-[var(--text-primary)]">
                      {pickingColleague && picker?.directoryFailed
                        ? t("mentionColleagueUnavailable")
                        : pickingColleague && picker?.delegationsFailed
                        ? entT("delegationsUnavailable")
                        : isGroupChat && !memberIds
                        ? t("mentionMembersUnavailable")
                        : mentionQuery.query ? t("mentionNoMatches") : t("mentionEmptyQuery")}
                    </div>
                    <div className="text-micro text-[var(--text-tertiary)]">
                      {t("mentionEscHint")}
                    </div>
                  </div>
                ) : (
                  <div className="p-1.5 space-y-0.5">
                    {pickingColleague && (picker?.directoryFailed || picker?.delegationsFailed) && (
                      <div role="status" className="px-2 py-1 text-caption text-[var(--text-secondary)]">
                        {picker.directoryFailed ? t("mentionColleagueUnavailable") : entT("delegationsUnavailable")}
                      </div>
                    )}
                    {filteredMentions.map((option, idx) => {
                      const active = idx === mentionIndex;
                      const group = option.task && idx === 0 ? entT("openTasks")
                        : option.colleague && filteredMentions[idx - 1]?.task ? entT("navDirectory") : null;
                      return (
                        <Fragment key={option.id}>
                          {group && (
                            <div className="px-2.5 py-1 text-caption font-medium text-[var(--text-tertiary)]">
                              {group}
                            </div>
                          )}
                          <button
                            id={mentionListId + "-" + idx}
                            type="button"
                            role="option"
                            tabIndex={-1}
                            aria-selected={active}
                            data-testid={`mention-option-${option.colleague?.userId ?? option.handle}`}
                            title={option.task ? [option.label, option.description].join(" · ")
                              : option.colleague && [option.description, option.colleague.userId].filter(Boolean).join(" · ")}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              applyMentionOption(option);
                            }}
                            onClick={(e) => {
                              if (e.detail === 0) applyMentionOption(option);
                            }}
                            onPointerMove={() => setMentionIndex(idx)}
                            className={`w-full flex items-center gap-2.5 rounded-[8px] px-2.5 py-1.5 text-left transition-colors cursor-pointer ${
                              active
                                ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)]"
                                : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                            }`}
                          >
                            {option.colleague ? (
                              <span className="flex min-w-0 flex-1 items-center">
                                <ColleagueTag person={{
                                  ...option.colleague,
                                  description: option.description || t("mentionColleagueNoPosition"),
                                }}>
                                  <InstanceStatusDot status={option.colleague.instanceStatus} t={entT} />
                                </ColleagueTag>
                              </span>
                            ) : (
                              <>
                                <span className="size-5 shrink-0 grid place-items-center overflow-hidden rounded-full">
                                  {option.kind === "bot" ? (
                                    <BotAvatar
                                      icon={option.icon}
                                      color={option.color}
                                      avatarUrl={option.avatarUrl}
                                      fallbackName={option.label}
                                      size={20}
                                    >
                                      <span
                                        className="size-5 rounded-full inline-flex items-center justify-center text-[10px] font-semibold"
                                        style={{
                                          background: "var(--avatar-indigo)",
                                          color: "var(--avatar-fg)",
                                        }}
                                      >
                                        {option.label.slice(0, 1).toUpperCase()}
                                      </span>
                                    </BotAvatar>
                                  ) : (
                                    <span className="size-5 rounded-full inline-flex items-center justify-center bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)] text-[11px] font-semibold text-[var(--text-secondary)]">
                                      {option.kind === "skill" ? (
                                        <Sparkles className="size-3" strokeWidth={1.75} />
                                      ) : (
                                        option.task ? <Reply className="size-3" /> : "@"
                                      )}
                                    </span>
                                  )}
                                </span>
                                <span className="min-w-0 flex-1">
                                  <span className="flex items-center gap-1 text-[13px] font-medium leading-[18px] text-[var(--text-primary)]">
                                    <span className="truncate">{option.label}</span>
                                  </span>
                                  {option.description ? (
                                    <span className="block truncate text-[11px] leading-[15px] text-[var(--text-tertiary)]">
                                      {option.description}
                                    </span>
                                  ) : null}
                                </span>
                              </>
                            )}
                            <Badge tone={option.kind === "skill" ? "info" : "neutral"} size="sm">
                              {option.task ? entT(option.task.delegation.direction)
                                : option.colleague ? t("mentionTypeColleague")
                                : option.kind === "skill"
                                ? t("mentionTypeSkill")
                                : option.kind === "everyone"
                                  ? t("mentionTypeEveryone")
                                  : t("mentionTypeBot")}
                            </Badge>
                          </button>
                        </Fragment>
                      );
                    })}
                    {pickingColleague && picker?.directoryPending && (
                      <div role="status" className="px-2.5 py-1 text-caption text-[var(--text-tertiary)]">{t("loading")}</div>
                    )}
                  </div>
                )}
              </div>
            </div>
          )}

          {replyTo && (
            <div className="flex items-center justify-between gap-2 pl-2.5 pr-0.5 py-0.5 border-l-2 border-[var(--accent)] text-caption text-[var(--text-secondary)]">
              <span className="truncate">
                {t("chatQuotePrefix")} {resolveSenderDisplayName(replyTo)}: {replyTo.content}
              </span>
              <IconButton label={t("cancel")} size="sm" onClick={() => updateReplyTo(null)}>
                <X strokeWidth={1.75} />
              </IconButton>
            </div>
          )}

          <ComposerAttachmentTray
            files={pendingFiles}
            labels={attachmentLabels}
            onOpen={onPreviewAttachment ? previewPendingFile : undefined}
            onRemove={(idx) => updatePendingFiles((prev) => prev.filter((_, i) => i !== idx))}
          />

          {voiceNote.error && (
            <div
              role="alert"
              data-testid="voice-note-error"
              className="flex items-center justify-between gap-2 rounded-[8px] border border-[var(--status-danger-border)] bg-[var(--status-danger-bg)] px-2.5 py-1.5 text-caption text-[var(--status-danger-text)]"
            >
              <span className="truncate">{voiceNote.error}</span>
              <span className="flex items-center gap-1.5 shrink-0">
                {voiceNote.canRetry && (
                  <Button
                    type="button"
                    size="xs"
                    variant="secondary"
                    onClick={() => void voiceNote.retry()}
                  >
                    {tVoice(locale, "composerRetry")}
                  </Button>
                )}
                <IconButton
                  type="button"
                  size="sm"
                  label={t("cancel")}
                  onClick={voiceNote.cancel}
                >
                  <X strokeWidth={1.75} />
                </IconButton>
              </span>
            </div>
          )}

          {voiceNote.active ? (
            <VoiceMemoLayer
              mode={voiceNote.state === "processing" ? "processing" : "recording"}
              starting={voiceNote.state === "requesting"}
              stream={voiceNote.stream}
              elapsedMs={voiceNote.elapsedMs}
              locale={locale}
              onDiscard={voiceNote.cancel}
              onSend={voiceNote.stop}
              onCancelProcessing={voiceNote.cancel}
            />
          ) : (
            <div className="flex items-end gap-2">
              <input
                ref={fileInputRef}
                type="file"
                multiple
                className="hidden"
                onChange={handleFileSelection}
              />
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <IconButton
                    label={t("attachBtnLabel")}
                    size="sm"
                    disabled={enterprisePaused}
                    data-testid="composer-attach-trigger"
                  >
                    <Paperclip strokeWidth={1.75} />
                  </IconButton>
                </DropdownMenuTrigger>
                <DropdownMenuContent side="top" align="start" className="min-w-[220px]">
                  <DropdownMenuItem
                    icon={<Upload strokeWidth={1.75} />}
                    onSelect={() => fileInputRef.current?.click()}
                  >
                    {t("composerAttachLocalFile")}
                  </DropdownMenuItem>
                  {storageConnections.length > 0 && (
                    <>
                      <DropdownMenuSeparator />
                      <DropdownMenuLabel>{t("composerAttachStorageHeader")}</DropdownMenuLabel>
                      {storageConnections.map((conn) => {
                        const label =
                          conn.accountLabel && conn.accountLabel !== conn.pluginName
                            ? `${conn.pluginName} · ${conn.accountLabel}`
                            : conn.pluginName;
                        return (
                          <DropdownMenuItem
                            key={conn.connectionId}
                            icon={<HardDrive strokeWidth={1.75} />}
                            onSelect={() => setActiveStoragePicker(conn)}
                          >
                            {label}
                          </DropdownMenuItem>
                        );
                      })}
                    </>
                  )}
                  {onOpenStoragePlugins && (
                    <>
                      <DropdownMenuSeparator />
                      <DropdownMenuItem
                        icon={<Settings2 strokeWidth={1.75} />}
                        onSelect={() => onOpenStoragePlugins()}
                      >
                        {t("composerAttachManageStorage")}
                      </DropdownMenuItem>
                    </>
                  )}
                </DropdownMenuContent>
              </DropdownMenu>
              {canMentionColleague && draftTargetId ? (
                <InlineComposer
                  ref={composerInputRef}
                  target={draftTargetId}
                  value={draft}
                  tasks={delegationTasks}
                  colleague={selectedColleague}
                  locale={locale}
                  controls={mentionQuery ? mentionListId : undefined}
                  activeOption={activeOptionId}
                  placeholder={composerPlaceholder}
                  onChange={(next, caret, colleague) => {
                    updateDraft(next, { colleague: colleague ?? null });
                    syncMentionAtCaret(next, caret);
                  }}
                  onCaret={syncMentionAtCaret}
                  onKeyDown={handleComposerKeyDown}
                  onPaste={handleComposerPaste}
                  onBlur={handleMentionBlur}
                />
              ) : (
                <textarea
                  ref={(element) => { composerInputRef.current = element; }}
                  rows={1}
                  value={draft}
                  onChange={(e) => {
                    const next = e.target.value;
                    updateDraft(next);
                    syncMentionAtCaret(next, e.target.selectionStart);
                  }}
                  onClick={(e) => {
                    const el = e.currentTarget;
                    syncMentionAtCaret(el.value, el.selectionStart);
                  }}
                  onKeyDown={handleComposerKeyDown}
                  onPaste={handleComposerPaste}
                  onBlur={handleMentionBlur}
                  aria-controls={mentionQuery ? mentionListId : undefined}
                  aria-activedescendant={activeOptionId}
                  disabled={enterprisePaused}
                  placeholder={composerPlaceholder}
                  className="bs-composer-textarea flex-1 min-w-0 text-body text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none disabled:cursor-not-allowed"
                />
              )}
              {voiceNote.available && !enterprisePaused && (
                <IconButton
                  type="button"
                  label={tVoice(locale, "composerVoiceNote")}
                  size="sm"
                  data-testid="composer-voice-note-btn"
                  onClick={() => void voiceNote.start()}
                >
                  <Mic strokeWidth={1.75} />
                </IconButton>
              )}
              {!draft.trim() && pendingFiles.length === 0 && stop.button ? stop.button : (
                <IconButton
                  type="submit"
                  label={t("sendBtn")}
                  variant="primary"
                  size="md"
                  pill
                  disabled={enterprisePaused || sending || pickingColleague || (!draft.trim() && pendingFiles.length === 0)}
                >
                  <ArrowUp strokeWidth={2} />
                </IconButton>
              )}
            </div>
          )}
        </div>
        {stickToBottom.showScrollToBottom && !isHistoryLoading && mentionQuery === null && (
          <div className="bs-scroll-to-bottom-wrap !mt-0">
            <button
              type="button"
              className="bs-scroll-to-bottom-btn bs-touch-target"
              data-testid="chat-scroll-to-bottom"
              aria-label={t("chatScrollToBottom")}
              title={t("chatScrollToBottom")}
              onClick={() => stickToBottom.scrollToBottom()}
            >
              <ArrowDown strokeWidth={2} />
            </button>
          </div>
        )}
      </form>

      {quickTask && quickTask.target === draftTargetId && enterpriseClient && (
        <QuickDelegationDialog
          selection={quickTask.task}
          client={enterpriseClient}
          t={entT}
          locale={locale}
          bots={bots}
          onClose={() => setQuickTask(null)}
          onChat={(prompt) => {
            setQuickTask(null);
            const { offset } = quickTask;
            const inserted = prompt + " ";
            updateDraft(draft.slice(0, offset) + inserted + draft.slice(offset));
            window.requestAnimationFrame(() => {
              const el = composerInputRef.current;
              el?.focus();
              el?.setSelectionRange(offset + inserted.length, offset + inserted.length);
            });
          }}
        />
      )}

      {activeStoragePicker && (
        <RemoteFilePickerModal
          open={Boolean(activeStoragePicker)}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setActiveStoragePicker(null);
          }}
          api={api}
          connectionId={activeStoragePicker.connectionId}
          connectionTitle={
            activeStoragePicker.accountLabel &&
            activeStoragePicker.accountLabel !== activeStoragePicker.pluginName
              ? `${activeStoragePicker.pluginName} · ${activeStoragePicker.accountLabel}`
              : activeStoragePicker.pluginName
          }
          capabilities={activeStoragePicker.capabilities}
          locale={locale}
          mode="files"
          existingAttachmentCount={pendingFiles.length}
          onFilesImported={(imported) => {
            updatePendingFiles((prev) => [...prev, ...imported]);
          }}
          onReauthorize={() => {
            setActiveStoragePicker(null);
            onOpenStoragePlugins?.();
          }}
        />
      )}

      {exchange && exchangeMessages.length > 0 && (
        <A2AExchangeSheet
          key={exchange.peerId}
          phase={exchange.phase}
          label={tv("a2aExchangeLabel", { name: `${exchangeSelfName} ↔ ${exchangePeerName}` })}
          self={{ bot: exchangeSelf, name: exchangeSelfName }}
          peer={{ bot: exchangePeer, name: exchangePeerName }}
          viewOnlyLabel={t("a2aViewOnly")}
          closeLabel={t("a2aCloseChat")}
          scrollContentKey={`${exchangeMessages.length}:${exchangeMessages[exchangeMessages.length - 1]?.id ?? ""}:${exchangeMessages[exchangeMessages.length - 1]?.content.length ?? 0}`}
          onClose={() => setExchange((cur) => (cur ? { ...cur, phase: "exiting" } : cur))}
          onAnimationEnd={() =>
            setExchange((cur) =>
              !cur ? cur : cur.phase === "exiting" ? null : cur.phase === "entering" ? { ...cur, phase: "open" } : cur,
            )
          }
        >
          <div className="max-w-[var(--bs-chat-max,760px)] mx-auto bs-transcript">
            {exchangeMessages.map((msg, index) => (
              <Fragment key={msg.id}>
                {shouldShowIdleGapTimestamp(exchangeMessages[index - 1]?.createdAt, msg.createdAt) && (
                  <IdleGapTimestamp
                    createdAt={msg.createdAt}
                    first={index === 0}
                    label={formatIdleGapTimestamp(msg.createdAt, locale, {
                      today: t("timestampToday"),
                      yesterday: t("timestampYesterday"),
                    })}
                  />
                )}
                {renderMessageRow(msg, {
                  position: messageGroupPosition(exchangeMessages, index),
                  gutter: "exchange",
                  interactive: false,
                  galleryMessages: exchangeMessages,
                })}
              </Fragment>
            ))}
          </div>
        </A2AExchangeSheet>
      )}

      <ContextMenuPopover
        open={contextMenu !== null}
        anchor={contextMenu ? { x: contextMenu.x, y: contextMenu.y } : null}
        items={contextMenuItems}
        ariaLabel={t("chatMessageMenuLabel")}
        onClose={closeContextMenu}
      />

      {identityChangeEvent && (
        <IdentityHistoryDialog
          api={api}
          bot={
            bots.find((b) => b.id === identityChangeEvent.botId) ?? {
              id: identityChangeEvent.botId,
              instructions: "",
            }
          }
          locale={locale}
          open
          event={{
            revisionId: identityChangeEvent.revisionId,
            previousRevisionId: identityChangeEvent.previousRevisionId,
            source: identityChangeEvent.source,
            charCount: identityChangeEvent.charCount,
            restoredFromId: identityChangeEvent.restoredFromId,
          }}
          onOpenChange={(open) => {
            if (!open) setIdentityChangeEvent(null);
          }}
        />
      )}

      {actionFeedback && (
        <div
          role="status"
          aria-live="polite"
          data-testid="chat-action-feedback"
          className="fixed bottom-24 left-1/2 -translate-x-1/2 z-[var(--z-toast)] px-3.5 py-1.5 rounded-full bs-glass-overlay text-caption text-[var(--text-primary)] pointer-events-none"
        >
          {actionFeedback}
        </div>
      )}
    </div>
  );
}
