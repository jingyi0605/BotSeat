import { useEffect, useState, type FormEvent } from "react";
import {
  ArrowUp,
  CheckCheck,
  ChevronDown,
  ChevronRight,
  CornerUpLeft,
  OctagonX,
  Sparkles,
  Target,
  Users,
  Wrench,
  X,
} from "lucide-react";
import {
  Badge,
  Button,
  Card,
  IconButton,
  MarkdownText,
  Spinner,
  StatusDot,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, ChannelDetailSnapshot, ChatMessage } from "../../lib/types";
import { ChatCardRenderer, type SecretSubmissionPayload } from "./ChatCards";

export interface ChatViewProps {
  api: WorkspaceApi | null;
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
}

export function ChatView({
  api,
  channelId,
  channelTitle,
  bots,
  locale = "zh-CN",
  enterprisePaused,
  refreshSeq = 0,
  stopBranchSignal = 0,
}: ChatViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [detail, setDetail] = useState<ChannelDetailSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [replyTo, setReplyTo] = useState<ChatMessage | null>(null);
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [showMentionBar, setShowMentionBar] = useState(false);

  // Initial load + live incremental refresh whenever SSE updates `refreshSeq` for this channel
  useEffect(() => {
    if (!api || !channelId) {
      setDetail(null);
      return;
    }
    let cancelled = false;
    if (refreshSeq === 0) {
      setLoading(true);
    }
    void api
      .getChannelDetail(channelId)
      .then((snap) => {
        if (!cancelled) setDetail(snap);
      })
      .catch(() => {
        if (!cancelled && refreshSeq === 0) setDetail({ channelId, messages: [] });
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, channelId, refreshSeq]);

  const handleStopRelay = async () => {
    if (!api || !channelId || !detail?.relay?.active) return;
    await api.stopChannelBranch(channelId, detail.relay.branchId);
    setDetail((prev) =>
      prev?.relay ? { ...prev, relay: { ...prev.relay, active: false } } : prev,
    );
  };

  // Honor keyboard shortcut `stopActiveBranch`
  useEffect(() => {
    if (stopBranchSignal > 0 && detail?.relay?.active) {
      void handleStopRelay();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stopBranchSignal]);

  const handleSend = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || !channelId || !draft.trim() || enterprisePaused || sending) return;
    setSending(true);
    try {
      const created = await api.sendChannelMessage(channelId, draft.trim(), replyTo?.id ?? null);
      setDetail((prev) =>
        prev
          ? { ...prev, messages: [...prev.messages, created] }
          : { channelId, messages: [created] },
      );
      setDraft("");
      setReplyTo(null);
      setShowMentionBar(false);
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
                      className="max-w-[78%] px-4 py-2.5 text-body text-[var(--text-primary)] border border-[var(--border-hairline)]"
                      style={{
                        background: "var(--chat-user-bg)",
                        borderRadius: "16px 16px 4px 16px",
                      }}
                    >
                      <MarkdownText
                        content={msg.content}
                        compact
                        copyLabel={t("copy")}
                        copiedLabel={t("copied")}
                      />
                    </div>
                    <div className="flex items-center gap-1 text-micro text-[var(--text-tertiary)] tabular-nums">
                      <span>{msg.senderName}</span>
                      {msg.readReceipt && <CheckCheck className="w-3.5 h-3.5" strokeWidth={1.75} />}
                    </div>
                  </div>
                );
              }

              const showThought = Boolean(expandedThinking[msg.id]);

              return (
                <article key={msg.id} className="space-y-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span
                        className="w-6 h-6 rounded-full inline-flex items-center justify-center text-[11px] font-semibold"
                        style={{
                          background: "var(--avatar-indigo)",
                          color: "var(--avatar-fg)",
                        }}
                      >
                        {msg.senderName.slice(0, 1).toUpperCase()}
                      </span>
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

                  {/* Editorial frameless Bot response with lightweight Markdown */}
                  <MarkdownText
                    content={msg.content}
                    copyLabel={t("copy")}
                    copiedLabel={t("copied")}
                  />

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
        </div>
      </div>

      {/* Adaptive Floating CSS Frosted Glass Composer */}
      <form onSubmit={(e) => void handleSend(e)} className="px-5 pb-4 pt-1">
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
              disabled={enterprisePaused || sending || !draft.trim()}
            >
              <ArrowUp strokeWidth={2} />
            </IconButton>
          </div>
        </div>
      </form>
    </div>
  );
}
