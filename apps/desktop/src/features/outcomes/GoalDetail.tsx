import { useEffect, useId, useState, type ReactNode } from "react";
import { AlertTriangle, Info, RefreshCw, MoreHorizontal, StickyNote } from "lucide-react";
import { Badge, Button, Input, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, LibraryEntryView, OutcomeRecord } from "../../lib/types";
import type { OutcomeCommand } from "../../lib/outcome-wire";
import * as Menu from "@radix-ui/react-dropdown-menu";
import {
  BriefFacts,
  ContractConfirmation,
  Disclosure,
  OutcomeSourceInfo,
  useOutcomeBrief,
} from "./GoalDisclosure";
import { GoalRichText } from "./GoalRichText";
import { OutcomeActions } from "./OutcomeActions";
import {
  ContractScope,
  CriteriaList,
  DateEditor,
  Deliverables,
  EvidenceList,
  HistorySection,
  PlannerConversation,
  MessageForm,
  Section,
  WorkList,
} from "./GoalDetailSections";
import {
  approvalTarget,
  criterionReview,
  dateKey,
  displayDate,
  finished,
  humanActionMode,
  isGoal,
  isPlanning,
  needsApproval,
  runningRevision,
  shift,
  status,
} from "./goal-model";

export type GoalStage =
  | "planning"
  | "approval"
  | "execution"
  | "review"
  | "terminal";

/** Lifecycle stage that decides what the compact goal detail shows first. */
export function goalStage(item: OutcomeRecord): GoalStage {
  if (finished(item)) return "terminal";
  if (needsApproval(item)) return "approval";
  if (["pending_acceptance", "review_pending"].includes(item.status))
    return "review";
  if (["planning", "draft"].includes(item.status)) return "planning";
  return "execution";
}

/** First sentence of free text, shortened; empty when it only repeats the title. */
export function sentence(text: string | null | undefined, title: string) {
  const line = (text ?? "").trim().split(/\n+/)[0] ?? "";
  if (line === title.trim()) return "";
  let s = (line.match(/^.*?(?:[。！？!?]|\.(?=\s|$))/)?.[0] ?? line).trim();
  if (s.length > 52 && /[。！？：；]/.test(s)) {
    const clause = s.match(/^.{14,64}?(?=[：；])/u);
    if (clause) s = clause[0] + "。";
  }
  const chars = Array.from(s);
  if (chars.length > 120) s = chars.slice(0, 119).join("").trimEnd() + "…";
  return s === title.trim() ? "" : s;
}

// Prefer evidence from this revision. A goal can also contain outputs from older plans.
function resultSummary(item: OutcomeRecord) {
  const summary = sentence(item.evidences.at(-1)?.summary, item.title);
  if (summary && !/^(完成|已完成|done|completed)[.!。！]?$/i.test(summary) && !summary.startsWith("```")) return summary;
  const outputs = item.raw?.outputs ?? [];
  for (let i = outputs.length - 1; i >= 0; i--) {
    const output = outputs[i];
    const current = output.work_item_id
      ? item.workItems.some((work) => work.id === output.work_item_id)
      : item.contractVersion <= 1;
    if (current) {
      const preview = sentence(output.content, item.title);
      return preview && !/^(?:```|~~~|[|#>])/.test(preview) ? preview : output.title;
    }
  }
  return "";
}

interface DetailProps {
  api: WorkspaceApi;
  item: OutcomeRecord;
  disabled: boolean;
  locale: Locale;
  bots: BotSummary[];
  perform: (work: () => Promise<OutcomeRecord>) => Promise<boolean>;
  /** Parent/child record links. */
  related?: ReactNode;
  /** The latest refresh of this record failed, so its actions may be outdated. */
  unconfirmed?: boolean;
  onRetry?: () => void;
  onMessageSent?: () => void;
  onOpenLibraryNote?: (entryId: string) => void;
}

export function Detail(props: DetailProps) {
  const { item } = props;
  if (!isGoal(item)) return <RecordDetail {...props} />;
  // A new proposal or stage starts collapsed with empty drafts.
  const key = [
    item.id,
    item.contractVersion,
    item.raw?.contractRevision?.id ?? "",
    goalStage(item),
  ].join(":");
  return <GoalDetail key={key} {...props} />;
}

function Head({
  item,
  locale,
  children,
}: {
  item: OutcomeRecord;
  locale: Locale;
  children?: ReactNode;
}) {
  return (
    <div className="go-detail-head">
      <div className="go-heading-copy">
        <h2 className="go-modal-title" title={item.title}>
          {item.title}
        </h2>
        <Badge>{translate(locale, status(item))}</Badge>
      </div>
      {children}
    </div>
  );
}

function Unconfirmed({
  locale,
  onRetry,
}: {
  locale: Locale;
  onRetry?: () => void;
}) {
  return (
    <div className="go-notices" role="alert">
      <p>
        <AlertTriangle size={14} aria-hidden />
        {translate(locale, "goUnconfirmed")}
      </p>
      {onRetry && (
        <Button size="sm" variant="secondary" onClick={onRetry}>
          {translate(locale, "retry")}
        </Button>
      )}
    </div>
  );
}

/** To-dos, notes and ideas keep their direct actions without a disclosure. */
function RecordDetail({
  api,
  item,
  disabled,
  locale,
  bots,
  perform,
  related,
  unconfirmed,
  onRetry,
}: DetailProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const saveDue = (day: string) =>
    perform(() => api.updateOutcomeDueDate(item.id, day));
  const send = (cmd: OutcomeCommand) =>
    perform(() => api.writeOutcome!(item.raw!, cmd));
  return (
    <div className="go-detail min-w-0 text-body-sm">
      {related && <div className="go-modal-related">{related}</div>}
      <Head item={item} locale={locale} />
      {item.contractSummary && item.contractSummary !== item.title && (
        <p className="go-detail-summary whitespace-pre-wrap">
          {item.contractSummary}
        </p>
      )}
      {item.raw?.attachments?.map((file, i) => (
        <p key={i} className="text-caption break-all">
          {file.fileName}
        </p>
      ))}
      {item.raw?.kind === "todo" ? (
        item.dueDate && (
          <p className="text-caption">
            {t("outcomesScheduleLabel")}{" "}
            <time className="go-date" dateTime={item.dueDate}>
              {displayDate(item.dueDate, locale)}
            </time>
          </p>
        )
      ) : (
        <DateEditor
          value={item.dueDate}
          locale={locale}
          disabled={disabled}
          save={saveDue}
        />
      )}
      {api.toggleOutcomeAutoAccept && (
        <div className="flex items-center justify-between gap-2">
          <span>{t("outcomesAutoAcceptLabel")}</span>
          <Switch
            checked={item.autoAcceptEnabled}
            disabled={disabled}
            ariaLabel={t("outcomesAutoAcceptLabel")}
            onCheckedChange={(v) =>
              void perform(() => api.toggleOutcomeAutoAccept!(item.id, v))
            }
          />
        </div>
      )}
      {unconfirmed ? (
        <Unconfirmed locale={locale} onRetry={onRetry} />
      ) : (
        <OutcomeActions
          item={item}
          locale={locale}
          paused={disabled}
          send={send}
          saveDue={saveDue}
          defaultBotId={(bots.find((b) => b.isPrimary) ?? bots[0])?.id}
        />
      )}
    </div>
  );
}

function LinkedNotesStrip({
  api,
  outcomeId,
  locale,
  onOpenLibraryNote,
}: {
  api: WorkspaceApi;
  outcomeId: string;
  locale: Locale;
  onOpenLibraryNote?: (entryId: string) => void;
}) {
  const [notes, setNotes] = useState<LibraryEntryView[]>([]);
  useEffect(() => {
    if (!api.listLibraryEntries) return;
    let active = true;
    void api
      .listLibraryEntries({ outcomeId, scope: "notes", limit: 20 })
      .then((res) => {
        if (active) setNotes(res.items.filter((entry) => entry.kind === "note"));
      })
      .catch(() => {
        if (active) setNotes([]);
      });
    return () => {
      active = false;
    };
  }, [api, outcomeId]);

  if (notes.length === 0) return null;
  const t = (key: AppMessageKey) => translate(locale, key);
  return (
    <div className="go-modal-related" aria-label={t("goalLinkedNotesTitle")}>
      {notes.map((note) => (
        <Button
          key={note.id}
          size="sm"
          variant="ghost"
          leftIcon={<StickyNote size={13} aria-hidden />}
          disabled={!onOpenLibraryNote}
          onClick={() => onOpenLibraryNote?.(note.id)}
        >
          {t("goalLinkedNotesTitle")} · {note.title}
        </Button>
      ))}
    </div>
  );
}

function GoalDetail({
  onMessageSent,
  onOpenLibraryNote,
  api,
  item,
  disabled,
  locale,
  bots,
  perform,
  related,
  unconfirmed,
  onRetry,
}: DetailProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const panelId = useId();
  const [expanded, setExpanded] = useState(false);
  const [mounted, setMounted] = useState(false);
  const [showGoal, setShowGoal] = useState(false);
  const [ending, setEnding] = useState(false);
  const [note, setNote] = useState("");
  const [draft, setDraft] = useState<{ workId: string; text: string }>();
  const overview = useOutcomeBrief(api, item);
  const stage = goalStage(item);
  const raw = item.raw;
  const revising = stage === "approval" && isPlanning(item);
  const reviewing = stage === "review";
  const confirmations: string[] = [];
  let blocker: AppMessageKey | undefined;
  if (reviewing && raw) {
    for (const c of raw.criteria ?? []) {
      if (!c.required) continue;
      const { result, missingEvidence } = criterionReview(raw, c);
      if (result === "FAIL") blocker = "goFailedChecks";
      else if (missingEvidence) blocker = "goEvidenceNeeded";
      else if (!result || result === "UNVERIFIED") confirmations.push(c.id);
    }
  }
  const canWrite = !!(raw && api.writeOutcome);
  const canMessage = canWrite && raw?.kind === "standard";
  const send = (cmd: OutcomeCommand) =>
    perform(() => api.writeOutcome!(raw!, cmd));
  const saveDue = (day: string) =>
    perform(() => api.updateOutcomeDueDate(item.id, day));
  const state = (action: string) => send({ path: "actions", action });

  const receiptWork = api.decideHumanReceipt
    ? item.workItems.find((w) => w.pendingReceiptId)
    : undefined;
  const available = item.workItems.filter(
    (w) => humanActionMode(item, w) === "receipt",
  );
  const humanWork =
    available.find((w) => w.status === "in_progress") ??
    available.find((w) => w.status === "paused") ??
    (item.status === "human_action_pending" ? available[0] : undefined);
  const returned = item.workItems.find((w) => humanActionMode(item, w) === "restart");
  const receipt = draft && draft.workId === humanWork?.id ? draft.text : "";
  const runningWork = item.workItems.find((w) => w.status === "in_progress");
  const nextWork = item.workItems.find(
    (w) => w.status === "todo" && w.kind === "bot",
  );
  const waiting = item.workItems.some(
    (w) => w.kind === "human_action" && raw?.workItems?.some(
      (r) => r.id === w.id && r.displayState === "waiting_dependency",
    ),
  );
  const decision = raw?.decisions?.find((d) =>
    ["open", "presented"].includes(d.status),
  );
  const failed = item.status === "failed";
  const paused = item.status === "paused";
  const plan = sentence(item.contractSummary, item.title);

  // One sentence on the current result or next step.
  let summary = "";
  let focus: "recover" | "resume" | "receipt" | "human" | undefined;
  if (stage === "planning") {
    summary = raw?.planningFailed
      ? t("goalPlanFailed")
      : t(isPlanning(item) ? "goSumPlanning" : "goSumDraft");
  } else if (stage === "approval") {
    // Keep long plans and fenced visuals in the source popover.
    const proposal = raw?.contractRevision?.goalStatement || item.contractSummary;
    const lead = proposal?.split(/^(?:```|~~~)/m, 1)[0].trim();
    summary = overview.brief?.intent?.title || lead || t("goSumApproval");
  } else if (stage === "review") {
    summary = resultSummary(item) || t("goSumReview");
  } else if (stage === "terminal") {
    summary =
      (item.status === "accepted" && (resultSummary(item) || plan)) ||
      t(
        item.status === "accepted"
          ? "goSumAccepted"
          : item.status === "cancelled"
            ? "goSumCancelled"
            : "goSumEnded",
      );
  } else if (failed) {
    summary = t("goSumFailed");
    if (canWrite) focus = "recover";
  } else if (paused) {
    summary = t("goSumPaused");
    if (canWrite) focus = "resume";
  } else if (receiptWork) {
    summary = tv("goSumReceipt", { task: receiptWork.title });
    focus = "receipt";
  } else if (item.status === "decision_pending") {
    summary = decision?.problem_summary
      ? tv("goSumDecision", { question: decision.problem_summary })
      : t("goSumAwaitingDecision");
  } else if (humanWork) {
    summary = tv("goSumHuman", { task: humanWork.title });
    focus = "human";
  } else if (item.status === "scheduled" && raw?.scheduledAt) {
    summary = tv("goSumScheduled", {
      date: displayDate(raw.scheduledAt, locale),
    });
  } else if (item.status === "approved") {
    summary = t("goStarting");
  } else if (runningWork) {
    summary = tv("goSumRunning", { task: runningWork.title });
  } else if (returned) {
    summary = tv("goReturnedTask", { task: returned.title });
  } else if (waiting) {
    summary = t("goWaitingPrerequisites");
  } else if (nextWork) {
    summary = tv("goSumNext", { task: nextWork.title });
  } else {
    summary =
      sentence(raw?.summary || item.contractSummary, item.title) ||
      t("goSumExecuting");
  }
  const endedAt =
    stage === "terminal" ? raw?.acceptedAt || raw?.updatedAt : undefined;
  const showProgress =
    stage === "execution" && !focus && item.status !== "decision_pending";
  const heading = item.status === "accepted"
    ? "goAcceptanceSummary"
    : showProgress || stage === "terminal" ? "goStatus" : "goNow";
  const currentHeading = t(heading);

  // Short material notices shown before any action.
  const notices: string[] = [];
  const old = stage === "approval" ? runningRevision(item) : null;
  if (old)
    notices.push(tv("goNoticeOldRunning", { old, new: item.contractVersion }));
  if (stage !== "terminal") notices.push(...(item.decisionNotices ?? []).filter(Boolean));
  if (stage !== "terminal" && item.dueDate) {
    const today = dateKey(new Date());
    const day = displayDate(item.dueDate, locale);
    if (item.dueDate < today) notices.push(tv("goNoticeLate", { date: day }));
    else if (item.dueDate <= dateKey(shift(new Date(), 1)))
      notices.push(tv("goNoticeDueSoon", { date: day }));
  }

  const toggle = () => {
    setMounted(true);
    setShowGoal(true);
    setExpanded((v) => !v);
  };
  async function sendMessage(text: string) {
    if (!text.trim() || disabled) return;
    if (await send({ path: "thread/messages", text })) {
      setNote("");
      if (!reviewing) onMessageSent?.();
    }
  }
  async function sendReview() {
    if (!note.trim() || disabled) return;
    if (canMessage) return sendMessage(note);
    if (
      await perform(() =>
        api.decideOutcomeAcceptance(
          item.id,
          "rework",
          note.trim(),
          raw?.revision,
        ),
      )
    )
      setNote("");
  }
  // Never approve a proposal this snapshot cannot confirm (e.g. a newer one exists).
  const unverified =
    stage === "approval" && !revising && approvalTarget(item) === null;
  const actions: ReactNode[] = [];
  const primary = (label: AppMessageKey, run: () => void) => (
    <Button
      key={label}
      size="sm"
      variant="primary"
      disabled={disabled}
      onClick={run}
    >
      {t(label)}
    </Button>
  );
  const secondary = (label: AppMessageKey, run: () => void) => (
    <Button
      key={label}
      size="sm"
      variant="secondary"
      disabled={disabled}
      onClick={run}
    >
      {t(label)}
    </Button>
  );
  if (
    stage === "planning" &&
    canWrite &&
    raw?.kind === "standard" &&
    !isPlanning(item)
  )
    actions.push(
      primary(
        "goalPlan",
        () => void send({ path: "plan", mode: "contract_plan" }),
      ),
    );
  const restart = showProgress && !runningWork && returned;
  if (restart)
    actions.push(
      secondary("goalStart", () =>
        void perform(() => api.updateHumanAction(item.id, restart.id, "start", undefined, item.contractVersion)),
      ),
    );
  if (focus === "recover")
    actions.push(
      primary("goalRecover", () => void send({ path: "reconcile" })),
    );
  if (focus === "resume")
    actions.push(primary("outcomesResumeBtn", () => void state("resume")));
  if (focus === "receipt" && receiptWork) {
    const decide = (decision: "accept" | "reject") => () =>
      void perform(() =>
        api.decideHumanReceipt!(
          item.id,
          receiptWork.id,
          receiptWork.pendingReceiptId!,
          decision,
        ),
      );
    actions.push(primary("goalReceiptAccept", decide("accept")));
    actions.push(secondary("goalReceiptReject", decide("reject")));
  }
  const scope = (
    <>
      <ContractScope item={item} locale={locale} />
      {!!raw?.criteria?.length && (
        <Section title={t("goCriteria")}>
          <CriteriaList item={item} locale={locale} disabled review={false} />
        </Section>
      )}
    </>
  );
  const view = { item, locale, api };
  const controls = {
    ...view,
    stage,
    bots,
    disabled,
    perform,
    send,
    saveDue,
    canWrite,
    skipId: focus === "human" ? humanWork?.id : restart ? restart.id : receiptWork?.id,
  };
  return (
    <article className="go-detail" data-stage={stage}>
      <Head item={item} locale={locale}>
        {!unconfirmed && (
          <div className="go-tools">
            {api.getOutcome && (
              <Button
                variant="ghost"
                size="xs"
                disabled={disabled}
                onClick={onRetry}
                aria-label={t("goRefreshGoal")}
                title={t("goRefreshGoal")}
              >
                <RefreshCw size={15} aria-hidden />
              </Button>
            )}
            <Button
              variant="ghost"
              size="xs"
              aria-label={t("goDetails")}
              title={t("goDetails")}
              aria-expanded={expanded}
              aria-controls={panelId}
              onClick={toggle}
            >
              <Info size={16} aria-hidden />
              {notices.length > 3 && <span>+{notices.length - 3}</span>}
            </Button>
            {canWrite && stage !== "terminal" && (
              <Menu.Root>
                <Menu.Trigger asChild>
                  <Button size="xs" variant="ghost" aria-label={t("goMore")}>
                    <MoreHorizontal size={16} />
                  </Button>
                </Menu.Trigger>
                <Menu.Content className="go-end-menu" align="end">
                  <Menu.Item
                    disabled={disabled}
                    onSelect={() => setEnding(true)}
                  >
                    {t("goEndGoal")}
                  </Menu.Item>
                </Menu.Content>
              </Menu.Root>
            )}
          </div>
        )}
      </Head>
      {unconfirmed ? (
        <Unconfirmed locale={locale} onRetry={onRetry} />
      ) : (
        <>
          {ending && (
            <div className="go-inline-form">
              <span>{t("goConfirmEnd")}</span>
              <Button size="sm" onClick={() => setEnding(false)}>
                {t("cancel")}
              </Button>
              <Button
                size="sm"
                variant="danger"
                disabled={disabled}
                onClick={() => void state("cancel")}
              >
                {t("goEndGoal")}
              </Button>
            </div>
          )}
          {related && <div className="go-modal-related">{related}</div>}
          <LinkedNotesStrip
            api={api}
            outcomeId={item.id}
            locale={locale}
            onOpenLibraryNote={onOpenLibraryNote}
          />
          {reviewing && (
            <>
              <section
                className="go-review"
                aria-label={t("goAcceptanceSummary")}
              >
                <h3>{t("goAcceptanceSummary")}</h3>
                <GoalRichText className="go-review-summary" content={summary} richBlocks={false} />
                {!!raw?.criteria?.length && (
                  <Disclosure title={t("goChecks")} initial={!!blocker}>
                    <CriteriaList item={item} locale={locale} disabled={disabled}
                      send={canWrite ? send : undefined} review={raw.status === "review_pending"} />
                    {canWrite && item.prereviewTurnId && raw.status === "review_pending" && (
                      <Button size="sm" variant="secondary" disabled={disabled}
                        onClick={() => void send({ path: "reviews/adopt-prereview", turnId: item.prereviewTurnId! })}>
                        {t("outcomesPreApproveBtn")}
                      </Button>
                    )}
                  </Disclosure>
                )}
                <div className="outcome-approval">
                  <label className="outcome-approval-comment">
                    {t(canMessage ? "goReviewFeedback" : "goRejectReason")}
                    <textarea
                      className="outcome-control"
                      rows={canMessage ? 2 : 1}
                      value={note}
                      disabled={disabled}
                      placeholder={t("goReviewHint")}
                      onChange={(e) => setNote(e.target.value)}
                      onKeyDown={(e) => {
                        if (
                          canMessage &&
                          e.key === "Enter" &&
                          (e.metaKey || e.ctrlKey) &&
                          !e.nativeEvent.isComposing
                        ) {
                          e.preventDefault();
                          void sendReview();
                        }
                      }}
                    />
                  </label>
                  {blocker ? (
                    <span role="alert" className="go-error">{t(blocker)}</span>
                  ) : confirmations.length > 0 && !note.trim() && (
                    <span className="go-muted">{tv("goConfirmChecks", { count: confirmations.length })}</span>
                  )}
                  <div className="outcome-direct-buttons">
                    <Button
                      size="sm"
                      variant={note.trim() ? "secondary" : "primary"}
                      disabled={disabled || !!blocker || !!note.trim() || isPlanning(item)}
                      onClick={() =>
                        void perform(() =>
                          api.decideOutcomeAcceptance(
                            item.id,
                            "accept",
                            undefined,
                            raw?.revision,
                            confirmations,
                          ),
                        )
                      }
                    >
                      {t("goAcceptResult")}
                    </Button>
                    <Button
                      size="sm"
                      variant={note.trim() ? "primary" : "secondary"}
                      disabled={disabled || !note.trim()}
                      onClick={() => void sendReview()}
                    >
                      {t(canMessage ? "goSendPlanner" : "goReject")}
                    </Button>
                  </div>
                  {isPlanning(item) && <p role="status">{t("goRevising")}</p>}
                </div>
                <StageDetails {...controls} reviewPanel />
              </section>
              <Button
                size="sm"
                aria-expanded={showGoal}
                onClick={() => setShowGoal((v) => !v)}
              >
                {t("goGoalDetails")}
              </Button>
            </>
          )}
          <div hidden={reviewing && !showGoal} className="go-goal-overview">
            <section className="outcome-brief" aria-label={t("goOverview")}>
              <section className="outcome-now" aria-label={currentHeading}>
                <p className="outcome-now-eyebrow" data-tone={heading === "goNow" ? "action" : undefined}>
                  {currentHeading}
                </p>
                {stage === "approval" ? (
                  <>
                    <h3>{t("goApproveQuestion")}</h3>
                    <div className="outcome-plan-scope">
                      <span className="outcome-plan-scope-label">
                        {t("goProposed")}
                      </span>
                      <div className="go-plan-preview">
                        <GoalRichText content={summary} className="go-detail-summary" richBlocks={false} />
                        <OutcomeSourceInfo
                          locale={locale}
                          name={t("goProposed")}
                        >
                          {scope}
                        </OutcomeSourceInfo>
                      </div>
                    </div>
                  </>
                ) : (
                  !reviewing &&
                  summary && <p className="go-detail-summary">{summary}</p>
                )}
                {focus === "receipt" && receiptWork?.receipt && (
                  <p className="go-detail-quote">{receiptWork.receipt}</p>
                )}
                {endedAt && (
                  <p className="go-muted">
                    {tv("goEndedAt", { date: displayDate(endedAt, locale) })}
                  </p>
                )}
                {unverified && (
                  <Unconfirmed locale={locale} onRetry={onRetry} />
                )}
                {notices.length > 0 && (
                  <ul className="go-notices" aria-label={t("goNotices")}>
                    {notices.slice(0, 3).map((text, i) => (
                      <li key={i}>
                        <AlertTriangle size={14} aria-hidden />
                        <span title={text}>{text}</span>
                      </li>
                    ))}
                  </ul>
                )}
                {focus === "human" && humanWork && (
                  <form
                    className="go-inline-form"
                    onSubmit={async (e) => {
                      e.preventDefault();
                      const text = receipt.trim();
                      if (
                        text &&
                        (await perform(() =>
                          api.updateHumanAction(
                            item.id,
                            humanWork.id,
                            "complete",
                            text,
                            item.contractVersion,
                          ),
                        ))
                      )
                        setDraft(undefined);
                    }}
                  >
                    <Input
                      className="flex-1 min-w-[160px]"
                      aria-label={t("outcomesReceiptPlaceholder")}
                      placeholder={t("outcomesReceiptPlaceholder")}
                      value={receipt}
                      onChange={(e) =>
                        setDraft({ workId: humanWork.id, text: e.target.value })
                      }
                    />
                    <Button
                      type="submit"
                      size="sm"
                      variant="primary"
                      disabled={disabled || !receipt.trim()}
                    >
                      {t("outcomesSubmitReceiptBtn")}
                    </Button>
                  </form>
                )}

                {stage === "approval" && (
                  <ContractConfirmation
                    locale={locale}
                    busy={disabled}
                    waiting={revising}
                    comment={note}
                    onComment={setNote}
                    canMessage={canMessage}
                    unverified={unverified}
                    onRequestChanges={(text) => void sendMessage(text)}
                    onApprove={() => {
                      const confirmation = [t("goConfirmation"), note.trim()]
                        .filter(Boolean)
                        .join("\n\n");
                      void perform(() =>
                        api.approveOutcomeContract(item.id, item, confirmation),
                      );
                    }}
                  />
                )}
                {actions.length > 0 && (
                  <div className="go-detail-actions">{actions}</div>
                )}
                {stage === "planning" && canMessage && (
                  <MessageForm
                    locale={locale}
                    disabled={disabled}
                    send={send}
                  />
                )}
              </section>
              <BriefFacts item={item} locale={locale} overview={overview} />
            </section>
            {mounted && (
              <section
                id={panelId}
                className="go-detail-more"
                aria-label={t("goSupporting")}
                hidden={!expanded}
              >
                {item.workItems.length > 0 && stage === "approval" && (
                  <Disclosure title={t("goTaskPlan")} initial>
                    <WorkList {...controls} controls={false} />
                  </Disclosure>
                )}
                {notices.length > 0 && (
                  <Section title={t("goNotices")}>
                    <ul className="go-notes">
                      {notices.map((text, i) => (
                        <li key={i}>{text}</li>
                      ))}
                    </ul>
                  </Section>
                )}
                {raw?.contractRevision && (
                  <div>
                    {t("goSavedPlan")}
                    <OutcomeSourceInfo locale={locale} name={t("goSavedPlan")}>
                      {scope}
                    </OutcomeSourceInfo>
                  </div>
                )}
                <StageDetails {...controls} />
              </section>
            )}
          </div>
          {(canMessage || item.planningNotes.length > 0) && (
            <div>
              <PlannerConversation {...view} />
            </div>
          )}
        </>
      )}
    </article>
  );
}

function StageDetails({
  reviewPanel = false,
  api,
  item,
  stage,
  locale,
  bots,
  disabled,
  perform,
  send,
  saveDue,
  canWrite,
  skipId,
}: {
  api: WorkspaceApi;
  item: OutcomeRecord;
  stage: GoalStage;
  locale: Locale;
  bots: BotSummary[];
  disabled: boolean;
  perform: DetailProps["perform"];
  send: (cmd: OutcomeCommand) => Promise<boolean>;
  saveDue: (day: string) => Promise<boolean>;
  canWrite: boolean;
  skipId?: string;
  reviewPanel?: boolean;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const raw = item.raw;
  const closed = stage === "terminal";
  const work = (title: AppMessageKey, controls: boolean) =>
    item.workItems.length > 0 && (
      <Section title={t(title)}>
        <WorkList
          api={api}
          item={item}
          locale={locale}
          bots={bots}
          disabled={disabled}
          perform={perform}
          send={send}
          controls={controls}
          skipId={skipId}
        />
      </Section>
    );
  const deliverables = !!raw?.outputs?.length && (
    <Section title={t("goDeliverables")}>
      <Deliverables item={item} />
    </Section>
  );
  const evidence = (editable: boolean) =>
    (editable || item.evidences.length > 0) && (
      <Section title={t("goEvidence")}>
        <EvidenceList
          api={api}
          item={item}
          locale={locale}
          disabled={disabled}
          perform={perform}
          editable={editable}
        />
      </Section>
    );
  const attachments = !!raw?.attachments?.length && (
    <Section title={t("goAttachments")}>
      {raw.attachments.map((file, i) => (
        <p key={i} className="break-all">
          {file.fileName}
        </p>
      ))}
    </Section>
  );
  const pausable =
    canWrite && raw && ["standard", "scheduled_once"].includes(raw.kind);
  const manage = !closed && (
    <Section title={t("goManage")}>
      <div className="go-manage">
        <DateEditor
          value={item.dueDate}
          locale={locale}
          disabled={disabled}
          save={saveDue}
        />
        {api.toggleOutcomeAutoAccept && (
          <div className="go-switch-row">
            <span>{t("outcomesAutoAcceptLabel")}</span>
            <Switch
              checked={item.autoAcceptEnabled}
              disabled={disabled}
              ariaLabel={t("outcomesAutoAcceptLabel")}
              onCheckedChange={(v) =>
                void perform(() => api.toggleOutcomeAutoAccept!(item.id, v))
              }
            />
          </div>
        )}
        {stage === "execution" && canWrite && raw?.kind === "standard" && (
          <MessageForm locale={locale} disabled={disabled} send={send} />
        )}
        <div className="go-inline-form">
          {pausable && item.status !== "paused" && (
            <Button
              size="sm"
              variant="secondary"
              disabled={disabled}
              onClick={() => void send({ path: "actions", action: "pause" })}
            >
              {t("outcomesPauseBtn")}
            </Button>
          )}
          {canWrite && raw?.kind === "tracked" && (
            <Button
              size="sm"
              variant="secondary"
              disabled={disabled}
              onClick={() =>
                void send({ path: "actions", action: "close_tracked" })
              }
            >
              {t("goalDone")}
            </Button>
          )}
        </div>
      </div>
    </Section>
  );

  if (reviewPanel)
    return (
      <>
        {deliverables}
        {attachments}
        {evidence(true)}
        {work("goProgress", true)}
      </>
    );
  return (
    <>
      {stage !== "review" && attachments}
      {stage !== "approval" &&
        stage !== "review" &&
        !!item.workItems.length && (
          <Disclosure title={t("goExecution")}>
            {work("goProgress", !closed)}
          </Disclosure>
        )}
      {stage !== "review" && deliverables && (
        <Disclosure title={t("goResults")}>{deliverables}</Disclosure>
      )}
      {stage !== "review" && item.evidences.length > 0 && (
        <Disclosure title={t("goReviewEvidence")}>{evidence(false)}</Disclosure>
      )}
      <HistorySection api={api} item={item} locale={locale} />
      {manage && <Disclosure title={t("goAdvanced")}>{manage}</Disclosure>}
    </>
  );
}
