import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronLeft, Hash, Send } from "lucide-react";
import { Badge, Button, Card, IconButton, Input } from "../../components/ui";
import { generateUuidV4 } from "../../lib/uuid-polyfill";
import type { Locale } from "../../lib/theme";
import type { EnterpriseClient } from "./client";
import { EmptyState, ErrorBar, PanelHeader, formatTime, useLoad, type EntT } from "./shared";
import type { ChannelMessageView, ChannelView } from "./types";

export interface ChannelsPanelProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  paused: boolean;
}

const POLL_MS = 15_000;

function ChannelRoom({
  channel,
  client,
  t,
  locale,
  paused,
  onBack,
}: {
  channel: ChannelView;
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  paused: boolean;
  onBack: () => void;
}) {
  const [messages, setMessages] = useState<ChannelMessageView[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [loading, setLoading] = useState(false);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  // Start from 0 so re-entering a room replays its history instead of the server's stored cursor.
  const cursor = useRef<number | undefined>(0);

  const sync = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const res = await client.syncChannel(channel.hubChannelId, cursor.current);
      setError(null);
      if (res.messages.length > 0) {
        setMessages((prev) => {
          const seen = new Set(prev.map((m) => `${m.sequence}:${m.id}`));
          const fresh = res.messages.filter((m) => !seen.has(`${m.sequence}:${m.id}`));
          return [...prev, ...fresh].sort((a, b) => a.sequence - b.sequence);
        });
        const maxSeq = Math.max(...res.messages.map((m) => m.sequence));
        cursor.current = Math.max(cursor.current ?? 0, maxSeq);
      }
    } catch (err) {
      setError(err);
    } finally {
      if (!silent) setLoading(false);
    }
  }, [client, channel.hubChannelId]);

  useEffect(() => {
    void sync(false);
    const id = window.setInterval(() => void sync(true), POLL_MS);
    return () => window.clearInterval(id);
  }, [sync]);

  const send = async () => {
    const content = draft.trim();
    if (!content) return;
    setSending(true);
    setError(null);
    try {
      const sent = await client.sendChannelMessage(channel.hubChannelId, content, generateUuidV4());
      setMessages((prev) => [...prev, { ...sent, content }]);
      setDraft("");
    } catch (err) {
      setError(err);
    } finally {
      setSending(false);
    }
  };

  const readOnly = !channel.canPost;
  return (
    <div data-testid="enterprise-channel-room">
      <PanelHeader
        title={`# ${channel.name}`}
        loading={loading}
        onRefresh={() => void sync()}
        t={t}
        actions={
          <IconButton label={t("back")} size="sm" onClick={onBack}>
            <ChevronLeft strokeWidth={1.75} />
          </IconButton>
        }
      />
      <ErrorBar error={error} t={t} onRetry={() => void sync()} />
      <div className="mb-3 max-h-[360px] space-y-2 overflow-y-auto" aria-live="polite">
        {messages.length === 0 && !loading ? <EmptyState>{t("emptyMessages")}</EmptyState> : null}
        {messages.map((m) => (
          <div key={`${m.sequence}:${m.id}`} className="rounded-lg bg-[var(--bg-surface-hover)] px-3 py-2 text-[13px]">
            <div className="mb-0.5 text-[11.5px] text-[var(--text-tertiary)]">
              {m.senderUserId ?? "—"} {m.createdAt ? `· ${formatTime(m.createdAt, locale)}` : ""}
            </div>
            <div className="whitespace-pre-wrap text-[var(--text-primary)]">{m.content}</div>
          </div>
        ))}
      </div>
      {readOnly ? (
        <p className="text-[12.5px] text-[var(--text-secondary)]">
          {channel.revoked ? t("channelRevoked") : t("channelReadOnly")}
        </p>
      ) : (
        <form
          className="flex items-end gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
        >
          <Input
            className="flex-1"
            aria-label={t("messagePlaceholder")}
            placeholder={t("messagePlaceholder")}
            value={draft}
            disabled={paused}
            onChange={(e) => setDraft(e.target.value)}
          />
          <Button
            type="submit"
            variant="primary"
            loading={sending}
            disabled={paused || !draft.trim()}
            leftIcon={<Send className="size-3.5" />}
          >
            {t("send")}
          </Button>
        </form>
      )}
    </div>
  );
}

export function ChannelsPanel({ client, t, locale, paused }: ChannelsPanelProps) {
  const list = useLoad(() => client.channels(), true, [client]);
  const [selected, setSelected] = useState<ChannelView | null>(null);

  if (selected) {
    return (
      <ChannelRoom
        channel={selected}
        client={client}
        t={t}
        locale={locale}
        paused={paused}
        onBack={() => setSelected(null)}
      />
    );
  }

  return (
    <div data-testid="enterprise-channels">
      <PanelHeader
        title={t("navChannels")}
        intro={t("channelsIntro")}
        loading={list.loading}
        onRefresh={list.reload}
        t={t}
      />
      <ErrorBar error={list.error} t={t} onRetry={list.reload} />
      {list.data && list.data.length === 0 ? <EmptyState>{t("emptyChannels")}</EmptyState> : null}
      <div className="space-y-2">
        {(list.data ?? []).map((c) => (
          <Card key={c.hubChannelId} padded interactive onClick={() => setSelected(c)} data-testid={`channel-${c.hubChannelId}`}>
            <div className="flex items-center gap-2">
              <Hash className="size-4 text-[var(--text-tertiary)]" strokeWidth={1.75} />
              <span className="truncate text-[14px] font-medium text-[var(--text-primary)]">{c.name}</span>
              <Badge tone={c.canPost ? "neutral" : "warning"} size="sm">
                {c.revoked ? t("channelRevokedBadge") : c.canPost ? c.memberRole : t("channelReadOnlyBadge")}
              </Badge>
              {c.projectId ? (
                <span className="text-[12px] text-[var(--text-tertiary)]">{c.projectId}</span>
              ) : null}
            </div>
          </Card>
        ))}
      </div>
    </div>
  );
}
