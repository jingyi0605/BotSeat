import { useEffect, useState } from "react";
import { Badge, Button, Card, SearchInput } from "../../components/ui";
import type { DraftColleague } from "../../lib/chat-drafts";
import type { EnterpriseClient } from "./client";
import { EmptyState, ErrorBar, InstanceStatusDot, PanelHeader, useLoad, type EntT } from "./shared";

export interface DirectoryPanelProps {
  client: EnterpriseClient;
  t: EntT;
  paused: boolean;
  onDelegate: (userId: string) => void;
  onChat?: (prompt: string, colleague: DraftColleague) => void;
}

/**
 * Colleague directory. Only identity fields are rendered: remote bot ids, bot links and
 * "control bot" affordances never appear (the server strips them; the UI never reads them).
 */
export function DirectoryPanel({ client, t, paused, onDelegate, onChat }: DirectoryPanelProps) {
  const [query, setQuery] = useState("");
  const [debounced, setDebounced] = useState("");
  useEffect(() => {
    const id = window.setTimeout(() => setDebounced(query), 300);
    return () => window.clearTimeout(id);
  }, [query]);
  const list = useLoad(() => client.directory(debounced), true, [client, debounced]);
  useEffect(() => {
    if (paused || list.loading) return;
    const timer = window.setTimeout(list.reload, 15_000);
    return () => window.clearTimeout(timer);
  }, [paused, list.loading, list.reload]);

  return (
    <div data-testid="enterprise-directory">
      <PanelHeader
        title={t("navDirectory")}
        intro={t("directoryIntro")}
        loading={list.loading}
        onRefresh={list.reload}
        t={t}
      />
      <SearchInput
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onClear={() => setQuery("")}
        placeholder={t("searchColleagues")}
        aria-label={t("searchColleagues")}
        className="mb-4"
      />
      <ErrorBar error={list.error} t={t} onRetry={list.reload} />
      {list.data && list.data.length === 0 ? <EmptyState>{t("emptyDirectory")}</EmptyState> : null}
      <div className="space-y-2">
        {(list.data ?? []).map((m) => (
          <Card key={m.userId || m.displayName} padded data-testid={`member-${m.userId}`}>
            <div className="flex items-center gap-3">
              <span
                aria-hidden="true"
                className="flex size-8 shrink-0 items-center justify-center rounded-full bg-[var(--bg-surface-active)] text-[13px] font-medium text-[var(--text-primary)]"
              >
                {(m.displayName || "?").slice(0, 1).toUpperCase()}
              </span>
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <span className="truncate text-[14px] font-medium text-[var(--text-primary)]">
                    {m.displayName}
                  </span>
                  {m.memberType !== "guest" && (
                    <InstanceStatusDot status={paused || list.error ? "offline" : m.instanceStatus} t={t} />
                  )}
                  <Badge tone={m.memberType === "guest" ? "warning" : "neutral"} size="sm">
                    {m.memberType === "guest" ? t("memberGuest") : t("memberMember")}
                  </Badge>
                </div>
                {m.title ? (
                  <div className="truncate text-[12px] text-[var(--text-tertiary)]">{m.title}</div>
                ) : null}
              </div>
              <Button
                size="sm"
                disabled={paused || !m.delegatable}
                title={m.delegatable ? undefined : t("guestCannotDelegate")}
                onClick={() => onChat
                  ? onChat(t("chatPromptFor", { name: m.displayName }), {
                      userId: m.userId, displayName: m.displayName, description: m.title ?? "",
                    })
                  : onDelegate(m.userId)}
              >
                {t("delegateToThem")}
              </Button>
            </div>
            {!m.delegatable ? (
              <p className="mt-2 text-[12px] text-[var(--text-tertiary)]">{t("guestCannotDelegate")}</p>
            ) : null}
          </Card>
        ))}
      </div>
    </div>
  );
}
