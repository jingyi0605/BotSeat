import { useEffect, useMemo, useState } from "react";
import { Plus, ShieldCheck } from "lucide-react";
import { Button, SegmentedControl } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import { AutoAcceptPanel } from "./AutoAcceptPanel";
import type { EnterpriseClient } from "./client";
import { DelegationCard } from "./DelegationCard";
import { NewDelegationDialog } from "./NewDelegationDialog";
import { EmptyState, ErrorBar, PanelHeader, useLoad, type EntT } from "./shared";
import type { DelegationDirection, DelegationView } from "./types";

export interface DelegationsPanelProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  bots: BotSummary[];
  paused: boolean;
  /** Bumps when `enterprise.delegation.*` events arrive or the stream reconnects. */
  refreshSeq: number;
  /** Colleague preselected by the directory (opens the compose dialog). */
  composeFor: string | null;
  onComposeHandled: () => void;
  onChanged: () => void;
  onChat?: (prompt: string) => void;
}

const FINISHED = new Set(["verified_accepted", "rejected", "cancelled", "revoked_aborted"]);

type Group = "attention" | "active" | "done";

export function groupDelegation(d: DelegationView): Group {
  if (FINISHED.has(d.status)) return "done";
  if (d.direction === "inbound" && d.status === "pending_acceptance") return "attention";
  if (d.direction === "outbound" && d.status === "delivered") return "attention";
  return "active";
}

export function DelegationsPanel({
  client,
  t,
  locale,
  bots,
  paused,
  refreshSeq,
  composeFor,
  onComposeHandled,
  onChanged,
  onChat,
}: DelegationsPanelProps) {
  const [direction, setDirection] = useState<DelegationDirection>("inbound");
  const [composeOpen, setComposeOpen] = useState(false);
  const [showRules, setShowRules] = useState(false);
  const list = useLoad(() => client.listDelegations(), true, [client, refreshSeq]);

  useEffect(() => {
    if (composeFor !== null) setShowRules(false);
  }, [composeFor]);

  const items = list.data ?? [];
  const byDirection = useMemo(() => items.filter((d) => d.direction === direction), [items, direction]);
  const counts = useMemo(
    () => ({
      inbound: items.filter((d) => d.direction === "inbound" && groupDelegation(d) === "attention").length,
      outbound: items.filter((d) => d.direction === "outbound" && groupDelegation(d) === "attention").length,
    }),
    [items],
  );

  const replace = (next: DelegationView) => {
    list.setData((prev) => {
      const rows = prev ?? [];
      return rows.some((r) => r.id === next.id)
        ? rows.map((r) => (r.id === next.id ? next : r))
        : [next, ...rows];
    });
    // A forward creates a second (child) record; reload to pick it up and refresh the badge.
    list.reload();
    onChanged();
  };

  const sections: Array<{ key: Group; label: string }> = [
    { key: "attention", label: direction === "inbound" ? t("groupNeedsMe") : t("groupToReview") },
    { key: "active", label: t("groupActive") },
    { key: "done", label: t("groupDone") },
  ];

  const dialogOpen = composeOpen || composeFor !== null;

  if (showRules) {
    return (
      <AutoAcceptPanel
        client={client}
        t={t}
        locale={locale}
        bots={bots}
        paused={paused}
        onBack={() => setShowRules(false)}
      />
    );
  }

  return (
    <div data-testid="enterprise-delegations">
      <PanelHeader
        title={t("navDelegations")}
        intro={t("delegationsIntro")}
        loading={list.loading}
        onRefresh={list.reload}
        t={t}
        actions={
          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="secondary"
              leftIcon={<ShieldCheck className="size-3.5" strokeWidth={1.75} />}
              onClick={() => setShowRules(true)}
              data-testid="open-auto-accept-rules-btn"
            >
              {t("navRules")}
            </Button>
            {onChat ? (
              <Button size="sm" variant="primary" disabled={paused} onClick={() => onChat(t("chatPrompt"))}>
                {t("chatDelegate")}
              </Button>
            ) : null}
            <Button
              size="sm"
              variant={onChat ? "secondary" : "primary"}
              disabled={paused}
              leftIcon={<Plus className="size-3.5" />}
              onClick={() => setComposeOpen(true)}
            >
              {t("newDelegation")}
            </Button>
          </div>
        }
      />
      <SegmentedControl
        ariaLabel={t("navDelegations")}
        value={direction}
        onChange={setDirection}
        options={[
          { value: "inbound", label: `${t("inbound")}${counts.inbound ? ` · ${counts.inbound}` : ""}` },
          { value: "outbound", label: `${t("outbound")}${counts.outbound ? ` · ${counts.outbound}` : ""}` },
        ]}
        className="mb-4"
      />
      <ErrorBar error={list.error} t={t} onRetry={list.reload} />

      {list.data && byDirection.length === 0 ? (
        <EmptyState>{direction === "inbound" ? t("emptyInbound") : t("emptyOutbound")}</EmptyState>
      ) : null}

      {sections.map((section) => {
        const rows = byDirection.filter((d) => groupDelegation(d) === section.key);
        if (rows.length === 0) return null;
        return (
          <section key={section.key} className="mb-5" aria-label={section.label}>
            <h3 className="mb-2 px-1 text-[12px] font-medium text-[var(--text-tertiary)]">
              {section.label} · {rows.length}
            </h3>
            <div className="space-y-2">
              {rows.map((d) => (
                <DelegationCard
                  key={d.id}
                  delegation={d}
                  onChat={onChat}
                  client={client}
                  t={t}
                  locale={locale}
                  bots={bots}
                  paused={paused}
                  onUpdated={replace}
                  onStale={list.reload}
                />
              ))}
            </div>
          </section>
        );
      })}

      <NewDelegationDialog
        open={dialogOpen}
        onOpenChange={(open) => {
          if (!open) {
            setComposeOpen(false);
            onComposeHandled();
          }
        }}
        client={client}
        t={t}
        paused={paused}
        initialRecipientId={composeFor}
        onCreated={(created) => {
          setDirection("outbound");
          replace(created);
        }}
      />
    </div>
  );
}
