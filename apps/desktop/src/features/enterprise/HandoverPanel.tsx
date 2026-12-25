import { useState } from "react";
import { Badge, Banner, Button, Card, Input } from "../../components/ui";
import type { Locale } from "../../lib/theme";
import type { EnterpriseClient } from "./client";
import { EmptyState, ErrorBar, PanelHeader, formatTime, useLoad, type EntT } from "./shared";
import type { HandoverManifestView, HandoverView } from "./types";

export interface HandoverPanelProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  paused: boolean;
  /** Refresh seq bumped by bootstrap/event refreshes. */
  refreshSeq: number;
  onOpenBot: (botId: string) => void;
}

function stageView(h: HandoverView, t: EntT): { tone: "warning" | "success" | "neutral"; label: string; detail: string } {
  switch (h.status) {
    case "staged":
      return { tone: "warning", label: t("handoverStaged"), detail: t("handoverStagedDetail") };
    case "activated":
      return { tone: "success", label: t("handoverActivated"), detail: t("handoverActivatedDetail") };
    case "cancelled":
      return { tone: "neutral", label: t("handoverCancelled"), detail: t("handoverCancelledDetail") };
    case "rolled_back":
      return { tone: "neutral", label: t("handoverRolledBack"), detail: t("handoverCancelledDetail") };
    default:
      return { tone: "neutral", label: h.status, detail: t("handoverUnknownDetail") };
  }
}

export function HandoverPanel({ client, t, locale, paused, refreshSeq, onOpenBot }: HandoverPanelProps) {
  const list = useLoad(() => client.incomingHandovers(), true, [client, refreshSeq]);
  const [outcomeRef, setOutcomeRef] = useState("");
  const [manifest, setManifest] = useState<HandoverManifestView | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const resume = async () => {
    setBusy(true);
    setError(null);
    try {
      setManifest(await client.resumeHandoverManifest(outcomeRef.trim()));
    } catch (err) {
      setManifest(null);
      setError(err);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div data-testid="enterprise-handover">
      <PanelHeader
        title={t("navHandover")}
        intro={t("handoverIntro")}
        loading={list.loading}
        onRefresh={list.reload}
        t={t}
      />
      <ErrorBar error={list.error} t={t} onRetry={list.reload} />
      {list.data && list.data.length === 0 ? <EmptyState>{t("emptyHandover")}</EmptyState> : null}
      <div className="space-y-2">
        {(list.data ?? []).map((h) => {
          const stage = stageView(h, t);
          return (
            <Card
              key={h.handoverId}
              padded
              accentStripe={h.status === "staged" ? "warning" : h.status === "activated" ? "success" : "none"}
              data-testid={`handover-${h.handoverId}`}
            >
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-[14px] font-medium text-[var(--text-primary)]">
                  {h.botName ?? t("handoverBotUnknown")}
                </span>
                <Badge tone={stage.tone} size="sm" data-status={h.status}>
                  {stage.label}
                </Badge>
                <Badge tone="neutral" size="sm">
                  {t("epoch")} {h.sourceEpoch} → {h.targetEpoch}
                </Badge>
              </div>
              <p className="mt-1 text-[12.5px] text-[var(--text-secondary)]">{stage.detail}</p>
              <div className="mt-1 text-[12px] text-[var(--text-tertiary)]">
                {t("handoverFrom")}: {h.sourceOwnerUserId} · {formatTime(h.updatedAt, locale)}
              </div>
              {h.status === "activated" && h.botLifecycle === "active" ? (
                <Button className="mt-2" size="sm" variant="primary" onClick={() => onOpenBot(h.botId)}>
                  {t("openBotChat")}
                </Button>
              ) : null}
            </Card>
          );
        })}
      </div>

      <h3 className="mb-2 mt-6 px-1 text-[12px] font-semibold uppercase tracking-wide text-[var(--text-tertiary)]">
        {t("manifestTitle")}
      </h3>
      <p className="mb-2 text-[12.5px] text-[var(--text-secondary)]">{t("manifestIntro")}</p>
      <form
        className="flex items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          void resume();
        }}
      >
        <Input
          className="flex-1"
          label={t("outcomeRef")}
          value={outcomeRef}
          onChange={(e) => setOutcomeRef(e.target.value)}
        />
        <Button type="submit" loading={busy} disabled={paused || !outcomeRef.trim()}>
          {t("resumeManifest")}
        </Button>
      </form>
      <div className="mt-2">
        <ErrorBar error={error} t={t} />
      </div>
      {manifest ? (
        <Card padded className="mt-3" data-testid="manifest-view">
          <Banner tone="success" role="status" className="mb-2">
            {t("manifestResumed")}: {manifest.outcomeRef}
          </Banner>
          <p className="whitespace-pre-wrap text-[13px] text-[var(--text-primary)]">{manifest.summaryText}</p>
          {manifest.evidence.length > 0 ? (
            <ul className="mt-2 list-disc pl-4 text-[12.5px] text-[var(--text-secondary)]">
              {manifest.evidence.map((e) => (
                <li key={e.evidenceId || e.title}>
                  {e.title} — {e.summary}
                </li>
              ))}
            </ul>
          ) : null}
          {manifest.gaps.length > 0 ? (
            <div className="mt-2 text-[12.5px]">
              <span className="font-medium">{t("gaps")}:</span> {manifest.gaps.join("; ")}
            </div>
          ) : null}
          {manifest.pending.length > 0 ? (
            <div className="mt-2 text-[12.5px]">
              <span className="font-medium">{t("pendingVerification")}:</span>{" "}
              {manifest.pending.map((p) => p.summary).join("; ")}
            </div>
          ) : null}
          {manifest.openDelegationIds.length > 0 ? (
            <div className="mt-2 text-[12.5px] text-[var(--text-tertiary)]">
              {t("openDelegations")}: {manifest.openDelegationIds.join(", ")}
            </div>
          ) : null}
        </Card>
      ) : null}
    </div>
  );
}
