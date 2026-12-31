import { useState } from "react";
import { ChevronDown, ChevronRight, Forward, Plus, Trash2 } from "lucide-react";
import { Badge, Button, Card, Input, Select, Switch, Textarea } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import type { EnterpriseClient } from "./client";
import {
  ErrorBar,
  FieldLabel,
  StatusBadge,
  formatTime,
  splitList,
  type EntT,
} from "./shared";
import type {
  DelegationView,
  DeliveryInput,
  DeliveryView,
  DirectoryMember,
  EvidenceRefView,
} from "./types";
import { BotSeatApiError } from "../../lib/api-client";

/** Evidence source types the server accepts outbound (private/credential/file kinds are never offered). */
export const EVIDENCE_SOURCE_TYPES = ["outcome_artifact", "document", "report", "link"] as const;

const ACTIVE_RECEIVER = new Set(["accepted", "in_progress", "rework_requested"]);

type Mode = null | "narrow" | "reject" | "progress" | "deliver" | "forward" | "rework";

export interface DelegationCardProps {
  delegation: DelegationView;
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  bots: BotSummary[];
  paused: boolean;
  /** Replace the card with the server's fresh record. */
  onUpdated: (next: DelegationView) => void;
  /** Reload the whole list (after a stale-version conflict). */
  onStale: () => void;
}

function DeliveryBlock({ title, d, t }: { title: string; d: DeliveryView; t: EntT }) {
  return (
    <div className="mt-2 rounded-lg bg-[var(--bg-surface-hover)] px-3 py-2 text-[12.5px]">
      <div className="font-medium text-[var(--text-primary)]">{title}</div>
      <p className="mt-1 whitespace-pre-wrap text-[var(--text-secondary)]">{d.summaryText}</p>
      {d.progressMilestone ? (
        <p className="mt-1 text-[var(--text-tertiary)]">
          {t("milestone")}: {d.progressMilestone}
        </p>
      ) : null}
      {d.evidenceRestricted ? (
        <p className="mt-1 text-[var(--status-warning-fg,inherit)]">{t("evidenceRestricted")}</p>
      ) : null}
      {d.evidence.length > 0 ? (
        <ul className="mt-1 list-disc pl-4 text-[var(--text-secondary)]">
          {d.evidence.map((e) => (
            <li key={e.evidenceId || e.title}>
              {e.title} — {e.summary}
            </li>
          ))}
        </ul>
      ) : null}
      {d.gaps.length > 0 ? (
        <div className="mt-1">
          <span className="font-medium">{t("gaps")}:</span>
          <ul className="list-disc pl-4 text-[var(--text-secondary)]">
            {d.gaps.map((g) => (
              <li key={g}>{g}</li>
            ))}
          </ul>
        </div>
      ) : null}
      {d.needsVerification || d.pending.length > 0 ? (
        <p className="mt-1 text-[var(--text-secondary)]">{t("needsVerification")}</p>
      ) : null}
    </div>
  );
}

function newEvidenceId(): string {
  return `ev-${Math.random().toString(36).slice(2, 10)}`;
}

export function DelegationCard({
  delegation: d,
  client,
  t,
  locale,
  bots,
  paused,
  onUpdated,
  onStale,
}: DelegationCardProps) {
  const [expanded, setExpanded] = useState(false);
  const [mode, setMode] = useState<Mode>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);

  // Form state (kept local; reset when a mode closes)
  const [executor, setExecutor] = useState("");
  const [nProject, setNProject] = useState(d.originChain?.scope.projectId ?? "");
  const [nResources, setNResources] = useState((d.originChain?.scope.allowedResources ?? []).join(", "));
  const [reason, setReason] = useState("");
  const [summary, setSummary] = useState("");
  const [milestone, setMilestone] = useState("");
  const [evidence, setEvidence] = useState<EvidenceRefView[]>([]);
  const [gaps, setGaps] = useState("");
  const [needsVerification, setNeedsVerification] = useState(false);
  const [fwdTo, setFwdTo] = useState("");
  const [fwdProject, setFwdProject] = useState(d.narrowedScope?.projectId ?? d.originChain?.scope.projectId ?? "");
  const [fwdResources, setFwdResources] = useState((d.narrowedScope?.allowedResources ?? d.originChain?.scope.allowedResources ?? []).join(", "));
  const [fwdNote, setFwdNote] = useState("");
  const [people, setPeople] = useState<DirectoryMember[] | null>(null);
  const [feedback, setFeedback] = useState("");

  const inbound = d.direction === "inbound";
  const counterpart = inbound ? d.senderUserId : d.recipientUserId;
  const readOnly = paused || busy;
  const depthLimit = d.originChain?.scope.maxForwardDepth ?? 3;

  const run = async (fn: () => Promise<DelegationView>) => {
    setBusy(true);
    setError(null);
    try {
      const next = await fn();
      onUpdated(next);
      setMode(null);
      // Forms share state across modes; start the next one clean.
      setSummary("");
      setMilestone("");
      setEvidence([]);
      setGaps("");
      setNeedsVerification(false);
      setReason("");
      setFeedback("");
    } catch (err) {
      setError(err);
      if (err instanceof BotSeatApiError && err.code === "delegation_late_receipt_rejected") onStale();
    } finally {
      setBusy(false);
    }
  };

  const openMode = (next: Mode) => {
    setError(null);
    setMode(mode === next ? null : next);
    if (next === "forward" && people === null) {
      void client
        .directory()
        .then((list) => setPeople(list.filter((p) => p.delegatable)))
        .catch((err: unknown) => setError(err));
    }
  };

  const progressPayload = (): DeliveryInput => ({
    summaryText: summary.trim(),
    ...(milestone.trim() ? { progressMilestone: milestone.trim() } : {}),
  });

  const deliveryPayload = (): DeliveryInput => ({
    ...progressPayload(),
    authorizedEvidenceRefs: evidence.filter((e) => e.title.trim()),
    uncoveredGaps: splitList(gaps),
    needsVerification,
  });

  const scopeOf = (project: string, resources: string) => ({
    ...(project.trim() ? { projectId: project.trim() } : {}),
    allowedResources: splitList(resources),
    maxForwardDepth: depthLimit,
  });

  const inReceiverFlow = inbound && ACTIVE_RECEIVER.has(d.status);
  const awaitingMyDecision = inbound && d.status === "pending_acceptance";
  const awaitingMyAcceptance = !inbound && d.status === "delivered";
  const canCancel = !inbound && d.status === "pending_acceptance";
  const frozen = d.status === "paused_policy" || d.status === "revoked_aborted";

  const botOptions = [
    { value: "", label: t("executorDefault") },
    ...bots.map((b) => ({ value: b.id, label: b.name })),
  ];

  return (
    <Card
      padded
      data-testid={`delegation-${d.id}`}
      accentStripe={awaitingMyDecision || awaitingMyAcceptance ? "warning" : "none"}
    >
      <div className="flex items-start gap-2">
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={expanded ? t("collapse") : t("expand")}
          className="mt-0.5 text-[var(--text-tertiary)]"
          onClick={() => setExpanded((v) => !v)}
        >
          {expanded ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />}
        </button>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="truncate text-[14px] font-medium text-[var(--text-primary)]">
              {d.title || t("untitledDelegation")}
            </span>
            <StatusBadge status={d.status} t={t} />
            <Badge tone="neutral" size="sm">
              {t("risk")}: {d.riskLevel}
            </Badge>
            {d.autoAcceptedRuleId ? (
              <Badge tone="info" size="sm">
                {t("autoAccepted")}
              </Badge>
            ) : null}
          </div>
          <div className="mt-0.5 text-[12px] text-[var(--text-tertiary)]">
            {inbound ? t("from") : t("to")}: {counterpart || "—"} · {formatTime(d.updatedAt, locale)}
          </div>
        </div>
      </div>

      {expanded ? (
        <div className="mt-3 border-t border-[var(--border-subtle)] pt-3 text-[12.5px]">
          {d.instructions ? (
            <p className="whitespace-pre-wrap text-[var(--text-secondary)]">{d.instructions}</p>
          ) : null}
          {d.originChain ? (
            <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-[var(--text-secondary)]">
              <dt className="text-[var(--text-tertiary)]">{t("originInitiator")}</dt>
              <dd>{d.originChain.originInitiatorUserId}</dd>
              <dt className="text-[var(--text-tertiary)]">{t("hops")}</dt>
              <dd>
                {d.originChain.hopCount} / {d.originChain.scope.maxForwardDepth}
              </dd>
              {d.originChain.visitedUserIds.length > 0 ? (
                <>
                  <dt className="text-[var(--text-tertiary)]">{t("handledBy")}</dt>
                  <dd>{d.originChain.visitedUserIds.join(" → ")}</dd>
                </>
              ) : null}
              {d.originChain.scope.projectId ? (
                <>
                  <dt className="text-[var(--text-tertiary)]">{t("scopeProject")}</dt>
                  <dd>{d.originChain.scope.projectId}</dd>
                </>
              ) : null}
              {d.originChain.scope.allowedResources.length > 0 ? (
                <>
                  <dt className="text-[var(--text-tertiary)]">{t("scopeResources")}</dt>
                  <dd>{d.originChain.scope.allowedResources.join(", ")}</dd>
                </>
              ) : null}
            </dl>
          ) : null}
          {d.decisionReason ? (
            <p className="mt-2 text-[var(--text-secondary)]">
              {t("reason")}: {d.decisionReason}
            </p>
          ) : null}
          {d.progress ? <DeliveryBlock title={t("latestProgress")} d={d.progress} t={t} /> : null}
          {d.delivery ? <DeliveryBlock title={t("delivery")} d={d.delivery} t={t} /> : null}
          {d.acceptanceFeedback ? (
            <p className="mt-2 text-[var(--text-secondary)]">
              {t("feedback")}: {d.acceptanceFeedback}
            </p>
          ) : null}
        </div>
      ) : null}

      {frozen ? (
        <p className="mt-3 text-[12.5px] text-[var(--text-secondary)]">
          {d.status === "paused_policy" ? t("pausedByPolicy") : t("revokedAborted")}
        </p>
      ) : null}

      <div className="mt-3 flex flex-wrap gap-2">
        {awaitingMyDecision ? (
          <>
            <Button
              size="sm"
              variant="primary"
              disabled={readOnly}
              onClick={() =>
                void run(() =>
                  client.decide(d.id, {
                    decision: "accept",
                    ...(executor ? { executorBotId: executor } : {}),
                  }),
                )
              }
            >
              {t("accept")}
            </Button>
            <Button size="sm" disabled={readOnly} onClick={() => openMode("narrow")}>
              {t("narrowAccept")}
            </Button>
            <Button size="sm" variant="danger" disabled={readOnly} onClick={() => openMode("reject")}>
              {t("reject")}
            </Button>
          </>
        ) : null}
        {canCancel ? (
          <Button
            size="sm"
            variant="danger"
            disabled={readOnly}
            leftIcon={<Trash2 className="size-3.5" />}
            onClick={() => void run(() => client.decide(d.id, { decision: "cancel" }))}
          >
            {t("cancelDelegation")}
          </Button>
        ) : null}
        {inReceiverFlow && d.executorBotId && (
          d.executorTaskId ? <Button size="sm" disabled={readOnly} onClick={async () => {
            setBusy(true);
            setError(null);
            try {
              const draft = await client.taskDraft(d.executorBotId!, d.executorTaskId!);
              if (!draft) { setError(new Error(t("draftPending"))); return; }
              setSummary(draft);
              setMode("deliver");
            } catch (err) { setError(err); } finally { setBusy(false); }
          }}>{t("reviewDraft")}</Button> :
          <Button size="sm" disabled={readOnly} onClick={() => void run(() => client.retryAssignment(d.id))}>
            {t("retryAssignment")}
          </Button>
        )}
        {inReceiverFlow ? (
          <>
            <Button size="sm" disabled={readOnly} onClick={() => openMode("progress")}>
              {t("reportProgress")}
            </Button>
            <Button size="sm" variant="primary" disabled={readOnly} onClick={() => openMode("deliver")}>
              {t("deliver")}
            </Button>
            <Button
              size="sm"
              disabled={readOnly}
              leftIcon={<Forward className="size-3.5" />}
              onClick={() => openMode("forward")}
            >
              {t("forward")}
            </Button>
          </>
        ) : null}
        {awaitingMyAcceptance ? (
          <>
            <Button
              size="sm"
              variant="primary"
              disabled={readOnly}
              onClick={() =>
                void run(() => client.decideAcceptance(d.id, "accept", d.acceptanceLockVersion))
              }
            >
              {t("acceptDelivery")}
            </Button>
            <Button size="sm" disabled={readOnly} onClick={() => openMode("rework")}>
              {t("requestRework")}
            </Button>
          </>
        ) : null}
      </div>

      {awaitingMyDecision && bots.length > 0 ? (
        <div className="mt-3 max-w-[280px]">
          <FieldLabel>{t("executorBot")}</FieldLabel>
          <Select
            value={executor}
            onValueChange={setExecutor}
            options={botOptions}
            aria-label={t("executorBot")}
          />
        </div>
      ) : null}

      {mode === "narrow" ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            void run(() =>
              client.decide(d.id, {
                decision: "narrow_accept",
                narrowedScope: scopeOf(nProject, nResources),
                ...(executor ? { executorBotId: executor } : {}),
              }),
            );
          }}
        >
          <Input
            label={t("scopeProject")}
            value={nProject}
            onChange={(e) => setNProject(e.target.value)}
          />
          <Input
            label={t("scopeResourcesHint")}
            value={nResources}
            onChange={(e) => setNResources(e.target.value)}
          />
          <Button type="submit" size="sm" variant="primary" disabled={readOnly}>
            {t("confirm")}
          </Button>
        </form>
      ) : null}

      {mode === "reject" ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            void run(() =>
              client.decide(d.id, { decision: "reject", ...(reason.trim() ? { reason: reason.trim() } : {}) }),
            );
          }}
        >
          <Textarea
            label={t("reasonOptional")}
            rows={2}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
          />
          <Button type="submit" size="sm" variant="danger" disabled={readOnly}>
            {t("reject")}
          </Button>
        </form>
      ) : null}

      {mode === "progress" ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            void run(() => client.reportProgress(d.id, progressPayload()));
          }}
        >
          <Textarea
            label={t("summaryRequired")}
            rows={3}
            required
            value={summary}
            onChange={(e) => setSummary(e.target.value)}
          />
          <Input
            label={t("milestone")}
            value={milestone}
            onChange={(e) => setMilestone(e.target.value)}
          />
          <Button type="submit" size="sm" variant="primary" disabled={readOnly || !summary.trim()}>
            {t("send")}
          </Button>
        </form>
      ) : null}

      {mode === "deliver" ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            void run(() => client.deliver(d.id, deliveryPayload()));
          }}
        >
          <Textarea
            label={t("summaryRequired")}
            rows={4}
            required
            value={summary}
            onChange={(e) => setSummary(e.target.value)}
          />
          <div>
            <FieldLabel>{t("evidence")}</FieldLabel>
            {evidence.map((ev, idx) => (
              <div key={ev.evidenceId} className="mb-2 grid grid-cols-1 gap-2 sm:grid-cols-[1fr_1fr_160px_auto]">
                <Input
                  aria-label={t("evidenceTitle")}
                  placeholder={t("evidenceTitle")}
                  value={ev.title}
                  onChange={(e) =>
                    setEvidence((rows) => rows.map((r, i) => (i === idx ? { ...r, title: e.target.value } : r)))
                  }
                />
                <Input
                  aria-label={t("evidenceSummary")}
                  placeholder={t("evidenceSummary")}
                  value={ev.summary}
                  onChange={(e) =>
                    setEvidence((rows) => rows.map((r, i) => (i === idx ? { ...r, summary: e.target.value } : r)))
                  }
                />
                <Select
                  aria-label={t("evidenceType")}
                  value={ev.sourceType}
                  onValueChange={(v) =>
                    setEvidence((rows) => rows.map((r, i) => (i === idx ? { ...r, sourceType: v } : r)))
                  }
                  options={EVIDENCE_SOURCE_TYPES.map((v) => ({ value: v, label: t(`evType_${v}` as never) }))}
                />
                <Button
                  size="xs"
                  variant="ghost"
                  aria-label={t("remove")}
                  onClick={() => setEvidence((rows) => rows.filter((_, i) => i !== idx))}
                >
                  <Trash2 className="size-3.5" />
                </Button>
              </div>
            ))}
            <Button
              size="xs"
              variant="ghost"
              leftIcon={<Plus className="size-3.5" />}
              onClick={() =>
                setEvidence((rows) => [
                  ...rows,
                  { evidenceId: newEvidenceId(), title: "", summary: "", sourceType: "outcome_artifact" },
                ])
              }
            >
              {t("addEvidence")}
            </Button>
          </div>
          <Textarea label={t("gapsHint")} rows={2} value={gaps} onChange={(e) => setGaps(e.target.value)} />
          <label className="flex items-center gap-2 text-[12.5px] text-[var(--text-secondary)]">
            <Switch
              checked={needsVerification}
              onCheckedChange={setNeedsVerification}
              ariaLabel={t("needsVerificationToggle")}
              size="sm"
            />
            {t("needsVerificationToggle")}
          </label>
          <Button type="submit" size="sm" variant="primary" disabled={readOnly || !summary.trim()}>
            {t("deliver")}
          </Button>
        </form>
      ) : null}

      {mode === "forward" ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            void run(async () => {
              const next = await client.forward(d.id, {
                nextRecipientUserId: fwdTo,
                requestedScope: scopeOf(fwdProject, fwdResources),
                ...(fwdNote.trim() ? { note: fwdNote.trim() } : {}),
              });
              return next;
            });
          }}
        >
          <div>
            <FieldLabel>{t("forwardTo")}</FieldLabel>
            <Select
              value={fwdTo}
              onValueChange={setFwdTo}
              searchable
              placeholder={t("chooseColleague")}
              aria-label={t("forwardTo")}
              options={(people ?? [])
                .filter(
                  (p) =>
                    p.userId !== d.originInitiatorUserId &&
                    !(d.originChain?.visitedUserIds ?? []).includes(p.userId),
                )
                .map((p) => ({ value: p.userId, label: p.displayName }))}
            />
          </div>
          <p className="text-[12px] text-[var(--text-tertiary)]">{t("forwardScopeHint")}</p>
          <Input label={t("scopeProject")} value={fwdProject} onChange={(e) => setFwdProject(e.target.value)} />
          <Input
            label={t("scopeResourcesHint")}
            value={fwdResources}
            onChange={(e) => setFwdResources(e.target.value)}
          />
          <Input label={t("note")} value={fwdNote} onChange={(e) => setFwdNote(e.target.value)} />
          <Button type="submit" size="sm" variant="primary" disabled={readOnly || !fwdTo}>
            {t("forward")}
          </Button>
        </form>
      ) : null}

      {mode === "rework" ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            void run(() =>
              client.decideAcceptance(d.id, "rework", d.acceptanceLockVersion, feedback.trim() || undefined),
            );
          }}
        >
          <Textarea
            label={t("reworkFeedback")}
            rows={3}
            value={feedback}
            onChange={(e) => setFeedback(e.target.value)}
          />
          <Button type="submit" size="sm" variant="primary" disabled={readOnly}>
            {t("requestRework")}
          </Button>
        </form>
      ) : null}

      <div className="mt-2">
        <ErrorBar error={error} t={t} />
      </div>
    </Card>
  );
}
