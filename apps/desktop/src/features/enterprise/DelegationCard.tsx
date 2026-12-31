import { useState, type RefObject } from "react";
import { ChevronDown, ChevronRight, Forward, Trash2 } from "lucide-react";
import { Badge, Button, Card, Input, Select, Switch, Textarea } from "../../components/ui";
import type { DraftColleague } from "../../lib/chat-drafts";
import { ColleagueTag, colleagueSelectOptions } from "./ColleagueTag";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import type { EnterpriseClient } from "./client";
import { ProjectPicker } from "./ProjectPicker";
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
  DeliveryView,
  DirectoryMember,
} from "./types";
import { canReportProgress, hasForwardLimit, isOpenDelegation } from "./delegationState";
import { BotSeatApiError } from "../../lib/api-client";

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
  onChat?: (prompt: string) => void;
  /** Open directly on the response field from the chat picker. */
  quick?: { counterpart: DraftColleague; inputRef: RefObject<HTMLTextAreaElement | null> };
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

export function DelegationCard({
  delegation: d,
  client,
  t,
  locale,
  bots,
  paused,
  onUpdated,
  onChat,
  quick,
  onStale,
}: DelegationCardProps) {
  const [expanded, setExpanded] = useState(false);
  const inbound = d.direction === "inbound";
  const inReceiverFlow = inbound && canReportProgress(d.status);
  const [mode, setMode] = useState<Mode>(quick && inReceiverFlow ? "progress" : null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);

  // Form state (kept local; reset when a mode closes)
  const [executor, setExecutor] = useState("");
  const [nProject, setNProject] = useState(d.originChain?.scope.projectId ?? "");
  const [nResources, setNResources] = useState((d.originChain?.scope.allowedResources ?? []).join(", "));
  const [reason, setReason] = useState("");
  const [summary, setSummary] = useState("");
  const [needsVerification, setNeedsVerification] = useState(false);
  const [fwdTo, setFwdTo] = useState("");
  const [fwdProject, setFwdProject] = useState(d.narrowedScope?.projectId ?? d.originChain?.scope.projectId ?? "");
  const [fwdResources, setFwdResources] = useState((d.narrowedScope?.allowedResources ?? d.originChain?.scope.allowedResources ?? []).join(", "));
  const [fwdNote, setFwdNote] = useState("");
  const [people, setPeople] = useState<DirectoryMember[] | null>(null);
  const [feedback, setFeedback] = useState("");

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

  const respond = (delivery: boolean) => {
    const summaryText = summary.trim();
    if (!summaryText || readOnly || !inReceiverFlow) return;
    void run(() => delivery
      ? client.deliver(d.id, { summaryText, authorizedEvidenceRefs: [], uncoveredGaps: [], needsVerification })
      : client.reportProgress(d.id, { summaryText }));
  };

  const scopeOf = (project: string, resources: string) => ({
    ...(project.trim() ? { projectId: project.trim() } : {}),
    allowedResources: splitList(resources),
    maxForwardDepth: depthLimit,
  });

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
          <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[12px] text-[var(--text-tertiary)]">
            <span>{inbound ? t("from") : t("to")}</span>
            {quick ? <ColleagueTag person={quick.counterpart} /> : counterpart || "—"}
            <span>{formatTime(d.updatedAt, locale)}</span>
          </div>
        </div>
      </div>

      {expanded || quick ? (
        <div className="mt-3 border-t border-[var(--border-subtle)] pt-3 text-[12.5px]">
          {d.instructions ? (
            <p className="whitespace-pre-wrap text-[var(--text-secondary)]">{d.instructions}</p>
          ) : null}
          {expanded && d.originChain ? (
            <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-[var(--text-secondary)]">
              <dt className="text-[var(--text-tertiary)]">{t("originInitiator")}</dt>
              <dd>{d.originChain.originInitiatorUserId}</dd>
              <dt className="text-[var(--text-tertiary)]">{t("hops")}</dt>
              <dd>
                {d.originChain.hopCount}{hasForwardLimit(depthLimit) && " / " + depthLimit}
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
        {onChat && isOpenDelegation(d.status) && (
          <Button size="sm" disabled={readOnly} onClick={() => onChat(t("chatTaskPrompt", { id: d.id }))}>
            {t("chatFollowUp")}
          </Button>
        )}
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
        {inReceiverFlow && !quick ? (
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
          <ProjectPicker
            client={client}
            t={t}
            label={t("scopeProject")}
            value={nProject}
            onChange={setNProject}
            allowEmpty
            disabled={readOnly}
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

      {inReceiverFlow && (mode === "progress" || mode === "deliver") ? (
        <form
          className="mt-3 space-y-2"
          onSubmit={(e) => {
            e.preventDefault();
            respond(!quick && mode === "deliver");
          }}
        >
          <Textarea
            ref={quick?.inputRef}
            label={t(quick ? "replyOrDeliver" : "summaryRequired")}
            rows={4}
            required
            value={summary}
            disabled={readOnly}
            onChange={(e) => setSummary(e.target.value)}
          />
          {quick || mode === "deliver" ? (
            <label className="flex items-center gap-2 text-[12.5px] text-[var(--text-secondary)]">
              <Switch
                checked={needsVerification}
                onCheckedChange={setNeedsVerification}
                ariaLabel={t("needsVerificationToggle")}
                size="sm"
                disabled={readOnly}
              />
              {t("needsVerificationToggle")}
            </label>
          ) : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="submit" size="sm" variant="primary" disabled={readOnly || !summary.trim()}>
              {t(quick ? "replyProgress" : mode === "deliver" ? "deliver" : "send")}
            </Button>
            {quick && (
              <Button type="button" size="sm" disabled={readOnly || !summary.trim()} onClick={() => respond(true)}>
                {t("deliver")}
              </Button>
            )}
          </div>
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
              className={fwdTo ? "bs-colleague-select" : undefined}
              onValueChange={setFwdTo}
              searchable
              placeholder={t("chooseColleague")}
              aria-label={t("forwardTo")}
              options={colleagueSelectOptions((people ?? []).filter(
                (p) => p.userId !== d.originInitiatorUserId &&
                  !(d.originChain?.visitedUserIds ?? []).includes(p.userId),
              ))}
            />
          </div>
          <p className="text-[12px] text-[var(--text-tertiary)]">{t("forwardScopeHint")}</p>
          <ProjectPicker
            client={client}
            t={t}
            label={t("scopeProject")}
            value={fwdProject}
            onChange={setFwdProject}
            allowEmpty
            disabled={readOnly}
          />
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
