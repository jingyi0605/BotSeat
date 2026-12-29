import { useEffect, useState } from "react";
import { Play } from "lucide-react";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { PluginWorkRecord } from "../../lib/types";
import type { GoalContext } from "./GoalDashboard";
import { displayDate } from "./goal-model";

export function needsAttention(item: PluginWorkRecord) {
  const { needsMeVisible, revision, acknowledgedRevision } = item.summary;
  return (
    !!item.attention &&
    needsMeVisible !== false &&
    (revision == null || revision !== acknowledgedRevision)
  );
}

export function usePluginActivity(
  api: WorkspaceApi | null,
  enabled: boolean,
  query: string,
  kind: string,
  refreshSeq = 0,
  trackBadge = false,
) {
  const [snapshot, setSnapshot] = useState<{ api: WorkspaceApi; items: PluginWorkRecord[] }>();
  const [error, setError] = useState(false);
  const [pending, setPending] = useState(false);
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    if ((!enabled && !trackBadge) || !api?.listPluginWork) return;
    let current = true;
    let timer: ReturnType<typeof setTimeout>;
    let fetching = false;
    async function load() {
      if (fetching || !api?.listPluginWork) return;
      fetching = true;
      clearTimeout(timer);
      try {
        const items = await api.listPluginWork();
        if (current) {
          setSnapshot({ api, items });
          setError(false);
        }
      } catch {
        if (current) {
          setSnapshot(undefined);
          setError(true);
        }
      } finally {
        fetching = false;
        if (current && enabled) timer = setTimeout(load, 30000);
      }
    }
    void load();
    window.addEventListener("focus", load);
    window.addEventListener("online", load);
    return () => {
      current = false;
      clearTimeout(timer);
      window.removeEventListener("focus", load);
      window.removeEventListener("online", load);
    };
  }, [api, enabled, trackBadge, refresh, refreshSeq]);
  const items = enabled && snapshot?.api === api && !kind ? snapshot.items : [];
  async function acknowledge(item: PluginWorkRecord) {
    const revision = item.summary.revision;
    if (!api?.acknowledgePluginWork || revision == null || pending) return;
    setPending(true);
    try {
      await api.acknowledgePluginWork(item.id, revision);
      setRefresh((n) => n + 1);
    } catch {
      setError(true);
    } finally {
      setPending(false);
    }
  }
  const search = query.trim().toLowerCase();
  const attention = items.filter(
    (item) =>
      needsAttention(item) &&
      [item.plugin, item.agentType, item.summary.title, item.summary.detail, item.summary.workspace]
        .join(" ")
        .toLowerCase()
        .includes(search),
  );
  const running = items.filter((item) => !needsAttention(item) && item.state === "working");
  const completed = items.filter(
    (item) =>
      !needsAttention(item) && ["completed", "ended", "interrupted", "failed"].includes(item.state),
  );
  return {
    attention,
    totalAttention: snapshot?.api === api ? snapshot.items.filter(needsAttention).length : undefined,
    running,
    completed,
    error: enabled && error,
    pending,
    acknowledge: api?.acknowledgePluginWork ? acknowledge : undefined,
  };
}
export type PluginActivity = ReturnType<typeof usePluginActivity>;

function label(item: PluginWorkRecord): AppMessageKey {
  if (item.attention === "permission") return "goPermission";
  if (item.attention === "question") return "goQuestion";
  if (item.attention === "error" || item.state === "failed") return "goalError";
  if (item.state === "interrupted") return "goInterrupted";
  if (item.state === "ended") return "goEnded";
  return item.state === "completed" ? "goalComplete" : "goalWork";
}

export function PluginCards({
  items,
  ctx,
  activity,
}: {
  items: PluginWorkRecord[];
  ctx: GoalContext;
  activity: PluginActivity;
}) {
  const t = (key: AppMessageKey) => translate(ctx.locale, key);
  const groups = new Map<string, PluginWorkRecord[]>();
  for (const item of items) {
    const key = item.connectionId + "/" + (item.summary.workspace ?? "");
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key)!.push(item);
  }
  return (
    <>
      {Array.from(groups, ([key, rows]) => {
        const pluginLabel = rows[0].plugin
          .split(/[-_]+/)
          .filter(Boolean)
          .map((part) => {
            const lower = part.toLowerCase();
            if (["dsh", "mcp", "api", "nas", "ssh", "s3", "t3"].includes(lower)) {
              return lower.toUpperCase();
            }
            return lower.charAt(0).toUpperCase() + lower.slice(1);
          })
          .join(" ");
        return (
        <section key={key} className="go-external">
          <h3>
            {[pluginLabel, rows[0].summary.workspace].filter(Boolean).join(" · ")}
          </h3>
          <div className="go-cards">
            {rows.map((item) => {
              const { summary, updatedAt } = item;
              const linked = summary.outcomeId && ctx.byId.get(summary.outcomeId);
              const attention = needsAttention(item);
              const running = item.state === "working" && !attention;
              return (
                <article key={item.id} className="go-card">
                  <div className="go-meta">
                    <span
                      className="go-tag"
                      data-tone={attention ? "warm" : running ? "info" : "muted"}
                    >
                      {running && <Play size={10} fill="currentColor" />}
                      {t(label(item))}
                    </span>
                    {item.agentType && (
                      <span className="go-agent" title={item.agentType}>
                        {item.agentType}
                      </span>
                    )}
                  </div>
                  <strong title={summary.title ?? undefined}>
                    {summary.title || t("goExternal")}
                  </strong>
                  {summary.detail && (
                    <span className="go-description" title={summary.detail}>
                      {summary.detail}
                    </span>
                  )}
                  {linked && (
                    <button className="go-parent" onClick={() => ctx.open(linked.id)}>
                      {linked.title}
                    </button>
                  )}
                  <time dateTime={updatedAt}>
                    {t("goSynced")} · {displayDate(updatedAt, ctx.locale)}
                  </time>
                  {attention && activity.acknowledge && summary.revision != null && (
                    <>
                      <span className="go-meta">{t("goExternalHint")}</span>
                      <button
                        className="go-action"
                        disabled={ctx.disabled || activity.pending}
                        onClick={() => void activity.acknowledge?.(item)}
                      >
                        {t("goAcknowledge")}
                      </button>
                    </>
                  )}
                </article>
              );
            })}
          </div>
        </section>
        );
      })}
    </>
  );
}
