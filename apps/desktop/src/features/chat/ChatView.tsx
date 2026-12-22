import { BotAvatar } from "../../components/brand/BotAvatar";
import { useEffect, useMemo, useRef, useState, type ChangeEvent, type FormEvent, type ReactNode } from "react";
import {
  AlertTriangle,
  ArrowUp,
  CheckCheck,
  ChevronDown,
  ChevronRight,
  CornerUpLeft,
  Eye,
  FileText,
  OctagonX,
  Paperclip,
  RefreshCw,
  Sparkles,
  Target,
  Users,
  Wrench,
  X,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  IconButton,
  MarkdownText,
  Spinner,
  StatusDot,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { formatByteSize, validateAttachmentBatch } from "../../lib/attachments";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
import {
  readCachedChannelDetail,
  writeCachedChannelDetail,
} from "../../lib/workspace-cache";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  ChannelDetailSnapshot,
  ChatMessage,
  DurableSendEntry,
  PreviewDocumentTarget,
} from "../../lib/types";
import {
  DurableSendScheduler,
  useDurableSend,
  type IncomingAttachmentFile,
} from "../../stores/durable-send";
import { ChatCardRenderer, type SecretSubmissionPayload } from "./ChatCards";

export interface ChatViewProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  authScope?: string;
  channelId: string | null;
  channelTitle: string;
  bots: BotSummary[];
  locale?: Locale;
  enterprisePaused: boolean;
  isEnterprise: boolean;
  /** Increments whenever SSE/poll delivers a new event for this channel, triggering live refresh. */
  refreshSeq?: number;
  /** Increments when the user triggers the `stopActiveBranch` shortcut. */
  stopBranchSignal?: number;
  /** Optional lazy rich-media Markdown renderer slot injected by the shell (zero cross-feature coupling). */
  renderRichContent?: (content: string, compact?: boolean) => ReactNode;
  /** Optional preview opener injected by the shell. */
  onPreviewAttachment?: (doc: PreviewDocumentTarget) => void;
  /** Optional follow-up draft pushed from the preview modal. */
  queuedPrompt?: { id: number; text: string } | null;
}

export function ChatView({
  api,
  bridge = hostBridge,
  authScope = "default",
  channelId,
  channelTitle,
  bots,
  locale = "zh-CN",
  enterprisePaused,
  refreshSeq = 0,
  stopBranchSignal = 0,
  renderRichContent,
  onPreviewAttachment,
  queuedPrompt,
}: ChatViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const botsById = useMemo(() => new Map(bots.map((bot) => [bot.id, bot])), [bots]);
  const [detail, setDetail] = useState<ChannelDetailSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [replyTo, setReplyTo] = useState<ChatMessage | null>(null);
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [showMentionBar, setShowMentionBar] = useState(false);
  const [pendingFiles, setPendingFiles] = useState<IncomingAttachmentFile[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  const [localQueuedEntries, setLocalQueuedEntries] = useState<DurableSendEntry[]>([]);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const localSchedulerRef = useRef<DurableSendScheduler | null>(null);
  const detailRef = useRef<ChannelDetailSnapshot | null>(null);
  detailRef.current = detail;
  const sharedDurableSend = useDurableSend();

  const appendDeliveredMessage = (delivered: ChatMessage) => {
    setDetail((prev) => {
      if (!prev || prev.channelId !== delivered.channelId) return prev;
      if (prev.messages.some((m) => m.id === delivered.id)) return prev;
      const next = { ...prev, messages: [...prev.messages, delivered] };
      if (authScope !== "default") {
        writeCachedChannelDetail(authScope, next);
      }
      return next;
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

  // Populate composer when preview drawer submits a follow-up question
  useEffect(() => {
    if (queuedPrompt?.text) {
      setDraft(queuedPrompt.text);
    }
  }, [queuedPrompt]);

  // Initial load + live incremental refresh whenever SSE updates `refreshSeq` for this channel.
  // Hydrates from per-scope local cache when available and preserves existing messages on outage.
  useEffect(() => {
    if (!api || !channelId) {
      setDetail(null);
      return;
    }
    let cancelled = false;
    const cached = authScope !== "default" ? readCachedChannelDetail(authScope, channelId) : null;
    const hasCurrentForChannel = detailRef.current?.channelId === channelId;
    if (cached && !hasCurrentForChannel) {
      setDetail(cached);
    }
    if (refreshSeq === 0 && !cached && !hasCurrentForChannel) {
      setLoading(true);
    }
    void api
      .getChannelDetail(channelId)
      .then((snap) => {
        if (cancelled) return;
        setDetail(snap);
        if (authScope !== "default") {
          writeCachedChannelDetail(authScope, snap);
        }
      })
      .catch(() => {
        if (!cancelled && !cached && detailRef.current?.channelId !== channelId) {
          setDetail({ channelId, messages: [] });
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, authScope, channelId, refreshSeq]);

  const handleStopRelay = async () => {
    if (!api || !channelId || !detail?.relay?.active) return;
    await api.stopChannelBranch(channelId, detail.relay.branchId);
    setDetail((prev) =>
      prev?.relay ? { ...prev, relay: { ...prev.relay, active: false } } : prev,
    );
  };

  useEffect(() => {
    if (stopBranchSignal > 0 && detail?.relay?.active) {
      void handleStopRelay();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stopBranchSignal]);

  const handleFileSelection = async (event: ChangeEvent<HTMLInputElement>) => {
    const selected = Array.from(event.target.files ?? []);
    event.target.value = "";
    if (selected.length === 0) return;

    const validation = validateAttachmentBatch(
      pendingFiles.length,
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
      const buf = await file.arrayBuffer();
      loaded.push({
        name: file.name,
        mimeType: file.type || "application/octet-stream",
        bytes: new Uint8Array(buf),
      });
    }
    setPendingFiles((prev) => [...prev, ...loaded]);
  };

  const handleSend = async (e: FormEvent) => {
    e.preventDefault();
    if (
      !api ||
      !channelId ||
      (!draft.trim() && pendingFiles.length === 0) ||
      enterprisePaused ||
      sending
    ) {
      return;
    }
    setSending(true);
    setAttachError(null);
    try {
      if (sharedDurableSend) {
        await sharedDurableSend.enqueue({
          channelId,
          content: draft.trim(),
          replyToId: replyTo?.id ?? null,
          attachments: pendingFiles,
        });
      } else if (localSchedulerRef.current) {
        await localSchedulerRef.current.enqueue({
          channelId,
          content: draft.trim(),
          replyToId: replyTo?.id ?? null,
          attachments: pendingFiles,
        });
      } else {
        const created = await api.sendChannelMessage(channelId, draft.trim(), replyTo?.id ?? null);
        setDetail((prev) =>
          prev
            ? { ...prev, messages: [...prev.messages, created] }
            : { channelId, messages: [created] },
        );
      }
      setDraft("");
      setReplyTo(null);
      setPendingFiles([]);
      setShowMentionBar(false);
    } catch {
      setAttachError(t("durableQueueEnqueueFailed"));
    } finally {
      setSending(false);
    }
  };

  const handleCardAction = async (messageId: string, action: Record<string, unknown>) => {
    if (!api || !channelId) return;
    const next = await api.submitCardAction(channelId, messageId, action);
    setDetail(next);
  };

  const handleSubmitSecret = async (messageId: string, payload: SecretSubmissionPayload) => {
    if (!api || !channelId) return;
    const next = await api.submitChannelSecret(channelId, messageId, payload);
    setDetail(next);
  };

  const renderMarkdown = (content: string, compact = false) => {
    if (renderRichContent) {
      return renderRichContent(content, compact);
    }
    return (
      <MarkdownText
        content={content}
        compact={compact}
        copyLabel={t("copy")}
        copiedLabel={t("copied")}
      />
    );
  };

  const channelPendingQueue = queuedEntries.filter((entry) => entry.channelId === channelId);

  if (loading && !detail) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{t("chatLoading")}</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 flex flex-col">
      {/* Multi-Bot Relay & Branch Stop Bar */}
      {detail?.relay && (
        <div className="px-5 pt-3">
          <div className="max-w-[760px] mx-auto rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2.5 min-w-0">
              <StatusDot tone={detail.relay.active ? "success" : "neutral"} pulse={detail.relay.active} />
              <div className="min-w-0">
                <div className="text-body-sm font-medium text-[var(--text-primary)] flex items-center gap-2">
                  <Users className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                  <span>
                    {detail.relay.active
                      ? `${t("chatRelayActive")}${detail.relay.currentBotName}`
                      : t("chatRelayStopped")}
                  </span>
                </div>
                <div className="text-micro text-[var(--text-tertiary)] truncate">
                  {detail.relay.queue.join(" → ")}
                </div>
              </div>
            </div>
            {detail.relay.active && (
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

      {/* Message Stream */}
      <div className="flex-1 min-h-0 overflow-y-auto px-5 py-4 bs-scroll-fade">
        <div className="max-w-[760px] mx-auto space-y-5 pb-4">
          {/* Group Goal & Group Tasks Board */}
          {detail?.groupGoal && (
            <Card accentStripe="info" className="p-4 space-y-3" data-testid="group-goal-board">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-h3 text-[var(--text-primary)]">
                  <Target className="w-4 h-4 text-[var(--status-info-fg)]" strokeWidth={1.75} />
                  <span>
                    {t("chatGroupGoalPrefix")}
                    {detail.groupGoal.title}
                  </span>
                </div>
                <Badge tone="info">{detail.groupGoal.progressPercent}%</Badge>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                {detail.groupGoal.tasks.map((task) => (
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
              {detail.relay?.subagents && detail.relay.subagents.length > 0 && (
                <div className="flex flex-wrap gap-1.5 pt-1 border-t border-[var(--border-hairline)]">
                  {detail.relay.subagents.map((sub) => (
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

          {/* Conversation Messages */}
          {detail && detail.messages.length > 0 ? (
            detail.messages.map((msg) => {
              if (msg.senderKind === "user") {
                return (
                  <div key={msg.id} className="flex flex-col items-end gap-1">
                    {msg.replyTo && (
                      <div className="text-micro text-[var(--text-tertiary)] px-2">
                        {t("chatQuotePrefix")} {msg.replyTo.senderName}: {msg.replyTo.excerpt}
                      </div>
                    )}
                    <div
                      className="max-w-[78%] px-4 py-2.5 text-body text-[var(--text-primary)] border border-[var(--border-hairline)] space-y-2"
                      style={{
                        background: "var(--chat-user-bg)",
                        borderRadius: "16px 16px 4px 16px",
                      }}
                    >
                      {msg.content && renderMarkdown(msg.content, true)}
                      {msg.attachments && msg.attachments.length > 0 && (
                        <div className="flex flex-wrap gap-1.5 pt-1">
                          {msg.attachments.map((att) => (
                            <button
                              key={att.id}
                              type="button"
                              onClick={() =>
                                onPreviewAttachment?.({
                                  id: att.id,
                                  assetSha256: att.sha256,
                                  name: att.name,
                                  mimeType: att.mimeType,
                                  sizeLabel: formatByteSize(att.byteSize),
                                  url: att.url,
                                  bytes: att.bytes,
                                  textContent: att.previewText,
                                })
                              }
                              className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-canvas-elevated)] text-caption text-[var(--text-primary)] hover:bg-[var(--bg-surface-hover)] cursor-pointer"
                            >
                              <FileText className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
                              <span className="truncate max-w-[180px]">{att.name}</span>
                              <Eye className="w-3 h-3 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                    <div className="flex items-center gap-1 text-micro text-[var(--text-tertiary)] tabular-nums">
                      <span>{msg.senderName}</span>
                      {msg.readReceipt && <CheckCheck className="w-3.5 h-3.5" strokeWidth={1.75} />}
                    </div>
                  </div>
                );
              }

              const sender = msg.senderBotId ? botsById.get(msg.senderBotId) : undefined;
              const showThought = Boolean(expandedThinking[msg.id]);

              return (
                <article key={msg.id} className="space-y-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <BotAvatar icon={sender?.icon} color={sender?.color} size={24}>
                        <span
                          className="w-6 h-6 rounded-full inline-flex items-center justify-center text-[11px] font-semibold"
                          style={{
                            background: "var(--avatar-indigo)",
                            color: "var(--avatar-fg)",
                          }}
                        >
                          {msg.senderName.slice(0, 1).toUpperCase()}
                        </span>
                      </BotAvatar>
                      <span className="text-body-sm font-medium text-[var(--text-primary)]">
                        {msg.senderName}
                      </span>
                    </div>
                    <button
                      type="button"
                      onClick={() => setReplyTo(msg)}
                      className="inline-flex items-center gap-1 text-micro text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <CornerUpLeft className="w-3 h-3" strokeWidth={1.75} />
                      {t("chatQuoteBtn")}
                    </button>
                  </div>

                  {/* Collapsible Thinking & Tool Call Pills */}
                  {(msg.thinkingDurationSec || (msg.toolCalls && msg.toolCalls.length > 0)) && (
                    <div className="space-y-2">
                      <div className="flex flex-wrap items-center gap-1.5">
                        {msg.thinkingDurationSec && (
                          <button
                            type="button"
                            onClick={() =>
                              setExpandedThinking((p) => ({ ...p, [msg.id]: !p[msg.id] }))
                            }
                            className="cursor-pointer"
                          >
                            <Badge tone="neutral">
                              <Sparkles className="w-3 h-3" strokeWidth={1.75} />
                              {t("chatThinkingLabel")} · {msg.thinkingDurationSec}s
                            </Badge>
                          </button>
                        )}
                        {msg.toolCalls?.map((tc) => {
                          const isOpen =
                            expandedTools[tc.id] ??
                            (tc.status === "error" || tc.status === "waiting_approval");
                          return (
                            <button
                              key={tc.id}
                              type="button"
                              onClick={() =>
                                setExpandedTools((p) => ({ ...p, [tc.id]: !isOpen }))
                              }
                              className="cursor-pointer"
                            >
                              <Badge
                                tone={
                                  tc.status === "error"
                                    ? "danger"
                                    : tc.status === "waiting_approval"
                                      ? "warning"
                                      : "success"
                                }
                                dot
                              >
                                <Wrench className="w-3 h-3" strokeWidth={1.75} />
                                {tc.summary} · {(tc.durationMs / 1000).toFixed(1)}s
                                {isOpen ? (
                                  <ChevronDown className="w-3 h-3" />
                                ) : (
                                  <ChevronRight className="w-3 h-3" />
                                )}
                              </Badge>
                            </button>
                          );
                        })}
                      </div>

                      {showThought && msg.thinkingSummary && (
                        <div className="pl-3 border-l-2 border-[var(--border-strong)] text-body-sm text-[var(--text-secondary)]">
                          {msg.thinkingSummary}
                        </div>
                      )}

                      {msg.toolCalls?.map((tc) => {
                        const isOpen =
                          expandedTools[tc.id] ??
                          (tc.status === "error" || tc.status === "waiting_approval");
                        if (!isOpen) return null;
                        return (
                          <div
                            key={`${tc.id}-detail`}
                            className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] overflow-hidden"
                            style={{ background: "var(--tool-card-bg)" }}
                          >
                            <div className="px-3 py-1.5 text-caption font-mono text-[var(--text-secondary)] border-b border-[var(--border-hairline)]">
                              {tc.toolName}
                            </div>
                            <div
                              className="p-3 text-code text-[var(--text-secondary)] space-y-1"
                              style={{ background: "var(--code-block-bg)" }}
                            >
                              {tc.paramsPreview && (
                                <div>
                                  {t("chatToolParamsLabel")} {tc.paramsPreview}
                                </div>
                              )}
                              {tc.resultPreview && (
                                <div>
                                  {t("chatToolResultLabel")} {tc.resultPreview}
                                </div>
                              )}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}

                  {/* Editorial frameless Bot response (lazy rich Markdown) */}
                  {renderMarkdown(msg.content, false)}

                  {/* Interactive Card Family */}
                  {msg.card && (
                    <ChatCardRenderer
                      card={msg.card}
                      locale={locale}
                      disabled={enterprisePaused}
                      onAction={(action) => handleCardAction(msg.id, action)}
                      onSubmitSecret={(payload) => handleSubmitSecret(msg.id, payload)}
                    />
                  )}
                </article>
              );
            })
          ) : (
            <Card className="p-6 text-center space-y-1.5">
              <div className="text-h2 text-[var(--text-primary)]">{channelTitle}</div>
              <p className="text-body-sm text-[var(--text-secondary)]">{t("chatEmptyHint")}</p>
            </Card>
          )}

          {/* Offline Durable Send Queue Pending / Retry Banner */}
          {channelPendingQueue.length > 0 && (
            <div className="space-y-2" data-testid="durable-send-queue-list">
              {channelPendingQueue.map((entry) => (
                <Card
                  key={entry.nonce}
                  accentStripe={entry.status === "permanent_error" ? "danger" : "warning"}
                  className="p-3 space-y-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="text-caption font-medium text-[var(--text-primary)]">
                      {t("durableQueuePendingPrefix")}{" "}
                      {entry.status === "uploading"
                        ? t("durableQueueUploading")
                        : entry.status === "sending"
                          ? t("durableQueueSending")
                          : entry.status === "permanent_error"
                            ? t("durableQueuePermanentError")
                            : t("durableQueueFailed")}
                    </div>
                    <div className="flex items-center gap-1.5">
                      {entry.status !== "permanent_error" && (
                        <Button
                          variant="secondary"
                          size="xs"
                          leftIcon={<RefreshCw strokeWidth={1.75} />}
                          onClick={() =>
                            void (
                              sharedDurableSend?.retryNow(entry.nonce) ??
                              localSchedulerRef.current?.retryNow(entry.nonce)
                            )
                          }
                        >
                          {t("durableQueueRetryBtn")}
                        </Button>
                      )}
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() =>
                          void (
                            sharedDurableSend?.discard(entry.nonce) ??
                            localSchedulerRef.current?.discard(entry.nonce)
                          )
                        }
                      >
                        {t("durableQueueDiscardBtn")}
                      </Button>
                    </div>
                  </div>
                  <div className="text-body-sm text-[var(--text-secondary)] truncate">
                    {entry.content}
                    {entry.attachments.length > 0
                      ? ` (${entry.attachments.map((a) => a.name).join(", ")})`
                      : ""}
                  </div>
                </Card>
              ))}
            </div>
          )}
        </div>
      </div>

      {/* Adaptive Floating CSS Frosted Glass Composer */}
      <form onSubmit={(e) => void handleSend(e)} className="px-5 pb-4 pt-1 space-y-2">
        {attachError && (
          <div className="max-w-[760px] mx-auto">
            <Banner tone="danger" icon={<AlertTriangle strokeWidth={1.75} />}>
              {attachError}
            </Banner>
          </div>
        )}

        <div className="max-w-[760px] mx-auto bs-glass-floating rounded-[var(--radius-composer)] px-3.5 py-2 space-y-2">
          {replyTo && (
            <div className="flex items-center justify-between gap-2 px-2.5 py-1 rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-secondary)]">
              <span className="truncate">
                {t("chatQuotePrefix")} {replyTo.senderName}: {replyTo.content}
              </span>
              <IconButton label={t("cancel")} size="sm" onClick={() => setReplyTo(null)}>
                <X strokeWidth={1.75} />
              </IconButton>
            </div>
          )}

          {pendingFiles.length > 0 && (
            <div className="flex flex-wrap gap-1.5 px-1">
              {pendingFiles.map((file, idx) => (
                <span
                  key={`${file.name}-${idx}`}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-primary)]"
                >
                  <FileText className="w-3 h-3 shrink-0" strokeWidth={1.75} />
                  <span className="truncate max-w-[140px]">{file.name}</span>
                  <span className="text-micro text-[var(--text-tertiary)] tabular-nums">
                    {formatByteSize(file.bytes.byteLength)}
                  </span>
                  <button
                    type="button"
                    aria-label={t("cancel")}
                    onClick={() => setPendingFiles((prev) => prev.filter((_, i) => i !== idx))}
                    className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <X className="w-3 h-3" strokeWidth={1.75} />
                  </button>
                </span>
              ))}
            </div>
          )}

          {showMentionBar && bots.length > 0 && (
            <div className="flex flex-wrap gap-1.5 px-1">
              {bots.map((b) => (
                <Button
                  key={b.id}
                  variant="secondary"
                  size="xs"
                  pill
                  onClick={() => {
                    setDraft((d) => `${d}${d.endsWith(" ") || !d ? "" : " "}@${b.name} `);
                    setShowMentionBar(false);
                  }}
                >
                  @{b.name}
                </Button>
              ))}
            </div>
          )}

          <div className="flex items-center gap-2">
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="hidden"
              onChange={(e) => void handleFileSelection(e)}
            />
            <IconButton
              label={t("attachBtnLabel")}
              size="sm"
              disabled={enterprisePaused}
              onClick={() => fileInputRef.current?.click()}
            >
              <Paperclip strokeWidth={1.75} />
            </IconButton>
            <Button
              variant="ghost"
              size="xs"
              pill
              disabled={enterprisePaused}
              onClick={() => setShowMentionBar((v) => !v)}
            >
              @Bot
            </Button>
            <input
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              disabled={enterprisePaused}
              placeholder={
                enterprisePaused
                  ? t("composerEnterprisePausedPlaceholder")
                  : `${t("composerSendToPrefix")} ${channelTitle} ${t("composerSendToSuffix")}`
              }
              className="flex-1 min-w-0 bg-transparent text-body text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none disabled:cursor-not-allowed"
            />
            <IconButton
              type="submit"
              label={t("sendBtn")}
              variant="primary"
              size="md"
              pill
              disabled={enterprisePaused || sending || (!draft.trim() && pendingFiles.length === 0)}
            >
              <ArrowUp strokeWidth={2} />
            </IconButton>
          </div>
        </div>
      </form>
    </div>
  );
}
